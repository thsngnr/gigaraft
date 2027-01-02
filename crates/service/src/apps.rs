// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Gives models to the programs that run them, without using up the space a second time where
//! that is possible: a hard link is another name for the same file. Nothing of the other program
//! is ever changed or deleted. Also finds models that such programs already have.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use dm_engine::EngineError;
use dm_huggingface::{Checksum, Kind, RepoFile};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
};

use crate::protocol::Failure;

/// Nothing smaller is worth looking for, or a model at all.
const SMALLEST: u64 = 10_000_000;
/// Folders can be huge, and links in them can lead in circles.
const DEEPEST: usize = 8;
const MOST: usize = 50_000;
/// How long the list of what other programs have is good enough.
const FRESH: Duration = Duration::from_secs(20);
const DRAFT: &str = ".gigaraft";

/// What ComfyUI calls the folders for the different parts of a model.
pub const KINDS: [&str; 25] = [
    "audio_encoders",
    "background_removal",
    "checkpoints",
    "classifiers",
    "clip",
    "clip_vision",
    "controlnet",
    "detection",
    "diffusion_models",
    "embeddings",
    "frame_interpolation",
    "geometry_estimation",
    "gligen",
    "hypernetworks",
    "latent_upscale_models",
    "loras",
    "model_patches",
    "optical_flow",
    "photomaker",
    "style_models",
    "text_encoders",
    "unet",
    "upscale_models",
    "vae",
    "vae_approx",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum App {
    LmStudio,
    Ollama,
    ComfyUi,
}

/// What only the person knows.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Places {
    #[serde(default)]
    pub comfyui: Option<PathBuf>,
    /// More folders with models.
    #[serde(default)]
    pub folders: Vec<PathBuf>,
}

/// A model of the library that is to be used.
pub struct Chosen {
    /// `owner/name`
    pub repo: String,
    pub is_modelscope: bool,
    /// If it is not the version that everybody gets.
    pub branch: Option<String>,
    /// With the place of each file on this computer.
    pub files: Vec<(RepoFile, PathBuf)>,
    /// Nobody has looked into these yet, by the position in `files`.
    pub unchecked: Vec<usize>,
}

pub struct Apps {
    folder: PathBuf,
    places: Mutex<Places>,
    /// Bytes that are done and all of them, while something large is being read or copied.
    work: Mutex<Option<Work>>,
    /// One at a time, or the progress would be about two things.
    turn: tokio::sync::Mutex<()>,
    seen: Mutex<Option<(Instant, Vec<Found>)>>,
}

#[derive(Default)]
struct Work {
    done: u64,
    total: u64,
    stop: bool,
}

#[derive(Clone, Debug)]
struct Found {
    path: PathBuf,
    size: u64,
}

fn failure(kind: &'static str, detail: impl Into<String>) -> Failure {
    Failure { kind, detail: detail.into() }
}

fn failed(error: std::io::Error) -> Failure {
    EngineError::from(error).into()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where the programs keep their settings. `DM_HOME` keeps tests away from the real ones.
fn home() -> Option<PathBuf> {
    let set = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    set("DM_HOME").or_else(|| set("USERPROFILE")).map(PathBuf::from)
}

/// The folder in which LM Studio looks for models, if it is installed.
fn lmstudio() -> Option<PathBuf> {
    let home = home()?;
    let moved = std::fs::read_to_string(home.join(".lmstudio-home-pointer")).ok();
    let base = moved.map_or_else(|| home.join(".lmstudio"), |path| PathBuf::from(path.trim()));
    if !base.is_dir() {
        return None;
    }
    let settings = std::fs::read(base.join("settings.json")).ok();
    let settings: Option<Value> = settings.and_then(|text| serde_json::from_slice(&text).ok());
    let chosen = settings.and_then(|all| Some(PathBuf::from(all["downloadsFolder"].as_str()?)));
    Some(chosen.filter(|path| path.is_absolute()).unwrap_or_else(|| base.join("models")))
}

/// Where Ollama keeps models unless it was told otherwise in its own window.
fn ollama() -> Option<PathBuf> {
    let set = std::env::var_os("OLLAMA_MODELS").filter(|value| !value.is_empty());
    let folder = match set {
        Some(folder) => PathBuf::from(folder),
        None => home()?.join(".ollama").join("models"),
    };
    folder.is_dir().then_some(folder)
}

/// Where the tools of Hugging Face keep what they download.
fn cache() -> Option<PathBuf> {
    Some(home()?.join(".cache").join("huggingface").join("hub"))
}

/// The folder `models`, whichever of the folders around it was chosen.
fn comfyui(chosen: &Path) -> Option<PathBuf> {
    [chosen.to_owned(), chosen.join("models"), chosen.join("ComfyUI").join("models")]
        .into_iter()
        .find(|folder| ["vae", "loras"].iter().all(|kind| folder.join(kind).is_dir()))
}

impl Apps {
    pub fn open(folder: &Path) -> Self {
        let places = std::fs::read(folder.join("apps.json")).ok();
        Self {
            folder: folder.to_owned(),
            places: Mutex::new(
                places.and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default(),
            ),
            work: Mutex::default(),
            turn: tokio::sync::Mutex::default(),
            seen: Mutex::default(),
        }
    }

    pub fn places(&self) -> Value {
        let places = lock(&self.places);
        json!({ "lmstudio": lmstudio(), "ollama": ollama(), "comfyui": places.comfyui,
                "cache": cache().filter(|folder| folder.is_dir()),
                "folders": places.folders })
    }

    pub fn set_places(&self, mut places: Places) -> Result<(), Failure> {
        if let Some(chosen) = &places.comfyui {
            let found = comfyui(chosen);
            let missing = || failure("no-comfyui", chosen.display().to_string());
            places.comfyui = Some(found.ok_or_else(missing)?);
        }
        if places.folders.len() > 50 || places.folders.iter().any(|folder| !folder.is_absolute()) {
            return Err(failure("invalid-input", "these folders are impossible"));
        }
        let draft = self.folder.join("apps.new");
        let text = serde_json::to_vec_pretty(&places).unwrap_or_default();
        std::fs::write(&draft, text)
            .and_then(|()| std::fs::rename(&draft, self.folder.join("apps.json")))
            .map_err(|error| failure("not-saved", error.to_string()))?;
        *lock(&self.places) = places;
        *lock(&self.seen) = None;
        Ok(())
    }

    pub fn progress(&self) -> Value {
        lock(&self.work)
            .as_ref()
            .map_or(Value::Null, |work| json!({ "done": work.done, "total": work.total }))
    }

    pub fn stop(&self) {
        if let Some(work) = &mut *lock(&self.work) {
            work.stop = true;
        }
    }

    /// Counts what has been done. False if it is to end.
    fn advance(&self, bytes: u64) -> bool {
        lock(&self.work).as_mut().is_none_or(|work| {
            work.done += bytes;
            !work.stop
        })
    }

    /// Makes the files known to the program. Without `may_copy` nothing is done that takes up
    /// space; the answer then is how much it would be.
    pub async fn hand_over(
        &self,
        app: App,
        chosen: &Chosen,
        kinds: &HashMap<String, String>,
        may_copy: bool,
    ) -> Result<Value, Failure> {
        let _turn = self.turn.lock().await;
        let result = self.hand(app, chosen, kinds, may_copy).await;
        *lock(&self.work) = None;
        result
    }

    async fn hand(
        &self,
        app: App,
        chosen: &Chosen,
        kinds: &HashMap<String, String>,
        may_copy: bool,
    ) -> Result<Value, Failure> {
        // Other programs trust us, and Ollama even uses the checksum as the name.
        for at in &chosen.unchecked {
            let (file, place) = &chosen.files[*at];
            if !tokio::task::block_in_place(|| self.has_content(place, file))? {
                return Err(failure("repair-first", &file.path));
            }
        }
        match app {
            App::LmStudio => tokio::task::block_in_place(|| self.to_lmstudio(chosen, may_copy)),
            App::ComfyUi => {
                tokio::task::block_in_place(|| self.to_comfyui(chosen, kinds, may_copy))
            }
            App::Ollama => self.to_ollama(chosen, may_copy).await,
        }
    }

    fn to_lmstudio(&self, chosen: &Chosen, may_copy: bool) -> Result<Value, Failure> {
        let models = lmstudio().ok_or_else(|| failure("no-lmstudio", ""))?;
        let branch =
            chosen.branch.as_ref().map(|name| format!("-{}", dm_huggingface::as_folder(name)));
        let name = format!("{}{}", chosen.repo, branch.unwrap_or_default());
        let parts = name.split('/').map(dm_engine::safe_file_name);
        let root = parts.fold(models, |path, part| path.join(part));
        let wanted = chosen.files.iter().filter(|(file, _)| has_extension(file, &["gguf"]));
        let wanted = wanted.map(|(file, from)| (file, from.clone(), root.join(&file.name)));
        let wanted = wanted.collect();
        let fresh = self.put(wanted, may_copy)?;
        Ok(json!({ "fresh": fresh, "folder": root }))
    }

    fn to_comfyui(
        &self,
        chosen: &Chosen,
        kinds: &HashMap<String, String>,
        may_copy: bool,
    ) -> Result<Value, Failure> {
        let models = lock(&self.places).comfyui.clone().filter(|folder| folder.is_dir());
        let models = models.ok_or_else(|| failure("no-comfyui", ""))?;
        let usable = ["safetensors", "sft", "ckpt", "pt", "pth", "gguf"];
        let mut wanted = Vec::new();
        for (file, from) in chosen.files.iter().filter(|(file, _)| has_extension(file, &usable)) {
            // Repositories made for ComfyUI have the same folders.
            let told = file.path.split('/').rev().skip(1).find(|part| KINDS.contains(part));
            // One repository can have files of different kinds, so the answer is for this one.
            let answer = kinds.get(&file.path).map(String::as_str);
            let kind = told.or(answer.filter(|kind| KINDS.contains(kind)));
            let kind = kind.ok_or_else(|| failure("which-kind", &file.path))?;
            let folder = models.join(kind);
            // Many repositories call their file the same.
            let is_common = ["model", "diffusion_pytorch_model", "pytorch_model"]
                .iter()
                .any(|name| file.name.to_lowercase().starts_with(name));
            let name = chosen.repo.rsplit('/').next().unwrap_or_default();
            let folder = if is_common { folder.join(name) } else { folder };
            wanted.push((file, from.clone(), folder.join(&file.name)));
        }
        // It shows these only with an extension.
        let gguf = wanted.iter().any(|(file, ..)| has_extension(file, &["gguf"]));
        let fresh = self.put(wanted, may_copy)?;
        Ok(json!({ "fresh": fresh, "folder": models, "gguf": gguf }))
    }

    /// Returns how many files were not there before.
    fn put(
        &self,
        wanted: Vec<(&RepoFile, PathBuf, PathBuf)>,
        may_copy: bool,
    ) -> Result<usize, Failure> {
        if wanted.is_empty() {
            return Err(failure("nothing-usable", ""));
        }
        let mut fresh = Vec::new();
        for (file, from, to) in wanted {
            if !to.exists() {
                fresh.push((from, to));
            } else if !is_same_file(&from, &to) && !self.has_content(&to, file)? {
                return Err(failure("other-file", to.display().to_string()));
            }
        }
        self.bring(&fresh, may_copy)?;
        Ok(fresh.len())
    }

    /// Equal size is not enough: it could be another version.
    fn has_content(&self, path: &Path, file: &RepoFile) -> Result<bool, Failure> {
        if std::fs::metadata(path).map_err(failed)?.len() != file.size {
            return Ok(false);
        }
        lock(&self.work).get_or_insert_default().total += file.size;
        let result = dm_huggingface::verify(path, &file.checksum, |read| self.advance(read));
        result.map_err(EngineError::from)?.ok_or_else(|| failure("stopped", ""))
    }

    /// Another name for each file, or a copy on another disk.
    fn bring(&self, files: &[(PathBuf, PathBuf)], may_copy: bool) -> Result<(), Failure> {
        let mut made = Vec::new();
        let result = self.link_or_copy(files, may_copy, &mut made);
        if result.is_err() {
            // All or nothing.
            made.iter().for_each(|path| drop(std::fs::remove_file(path)));
        }
        result
    }

    fn link_or_copy(
        &self,
        files: &[(PathBuf, PathBuf)],
        may_copy: bool,
        made: &mut Vec<PathBuf>,
    ) -> Result<(), Failure> {
        let mut copies = Vec::new();
        for (from, to) in files {
            std::fs::create_dir_all(to.parent().unwrap_or(to)).map_err(failed)?;
            // A second name for a link would not lead to the file any more.
            let real = std::fs::canonicalize(from);
            if real.is_ok_and(|real| std::fs::hard_link(real, to).is_ok()) {
                made.push(to.clone());
            } else {
                copies.push((from, to, std::fs::metadata(from).map_err(failed)?.len()));
            }
        }
        let total: u64 = copies.iter().map(|(.., size)| size).sum();
        if let Some((_, to, _)) = copies.first() {
            let free = dm_engine::free_space(to.parent().unwrap_or(to)).ok();
            if free.is_some_and(|free| free < total) {
                return Err(failure("no-space", format!("{total} bytes are needed")));
            }
            if !may_copy {
                return Err(failure("needs-copy", total.to_string()));
            }
            lock(&self.work).get_or_insert_default().total += total;
        }
        for (from, to, _) in copies {
            self.copy(from, to)?;
            made.push(to.clone());
        }
        Ok(())
    }

    /// Nobody sees the copy before it is complete.
    fn copy(&self, from: &Path, to: &Path) -> Result<(), Failure> {
        let mut draft = to.as_os_str().to_owned();
        draft.push(DRAFT);
        let draft = PathBuf::from(draft);
        let write = || -> std::io::Result<bool> {
            let mut source = std::fs::File::open(from)?;
            // A file of this name is left from an interrupted copy. It is not written into,
            // because it could be another name of something else.
            let _ = std::fs::remove_file(&draft);
            let mut target = std::fs::File::create_new(&draft)?;
            let mut buffer = vec![0; 4 << 20];
            loop {
                let count = source.read(&mut buffer)?;
                if count == 0 {
                    // That it came from the internet stays known.
                    if let Ok(mark) = std::fs::read(mark_of(from)) {
                        let _ = std::fs::write(mark_of(&draft), mark);
                    }
                    target.sync_all()?;
                    return Ok(true);
                }
                target.write_all(&buffer[..count])?;
                if !self.advance(count as u64) {
                    return Ok(false);
                }
            }
        };
        let result = match write() {
            Ok(true) => dm_engine::move_new(&draft, to).map_err(failed),
            Ok(false) => Err(failure("stopped", "")),
            Err(error) => Err(failed(error)),
        };
        if result.is_err() {
            let _ = std::fs::remove_file(&draft);
        }
        result
    }

    async fn to_ollama(&self, chosen: &Chosen, may_copy: bool) -> Result<Value, Failure> {
        let client = Ollama::find().await?;
        let only: Vec<RepoFile> = chosen.files.iter().map(|(file, _)| file.clone()).collect();
        let choices = dm_huggingface::choices(&only);
        let vision = dm_huggingface::suggested_vision(&choices).map(|at| &choices[at]);
        let models = choices.iter().filter(|choice| choice.kind == Kind::Model && choice.complete);
        // First everything that is needed, so that the question about space is about all of it.
        let mut wanted = Vec::new();
        let mut missing: Vec<(String, PathBuf)> = Vec::new();
        for choice in models {
            let parts = choice.files.iter().chain(vision.iter().flat_map(|choice| &choice.files));
            let mut files = HashMap::new();
            for at in parts {
                let (file, from) = &chosen.files[*at];
                let Checksum::Sha256(hash) = &file.checksum else {
                    return Err(failure("nothing-usable", &file.path));
                };
                let hash = hash.to_lowercase();
                let is_known = missing.iter().any(|(other, _)| *other == hash);
                if !is_known && !client.has(&hash).await? {
                    missing.push((hash.clone(), from.clone()));
                }
                files.insert(file.name.clone(), hash);
            }
            wanted.push((choice, files));
        }
        if wanted.is_empty() {
            return Err(failure("nothing-usable", ""));
        }
        if !missing.is_empty() {
            let blobs = client.blobs().await.ok_or_else(|| failure("no-ollama-folder", ""))?;
            let place = |hash: &str| blobs.join(format!("sha256-{hash}"));
            // What is there without being known to it was left by something else.
            let pairs: Vec<_> = missing
                .iter()
                .map(|(hash, from)| (from.clone(), place(hash)))
                .filter(|(_, to)| !to.exists())
                .collect();
            tokio::task::block_in_place(|| self.bring(&pairs, may_copy))?;
            for (hash, _) in &missing {
                if !client.has(hash).await? {
                    // It keeps its models somewhere else, so this is of no use there.
                    pairs.iter().for_each(|(_, to)| drop(std::fs::remove_file(to)));
                    return Err(failure("no-ollama-folder", blobs.display().to_string()));
                }
            }
        }
        let (mut names, mut fresh) = (Vec::new(), 0);
        for (choice, files) in &wanted {
            // The name it would have if Ollama itself had downloaded it.
            let site = if chosen.is_modelscope { "modelscope.cn" } else { "hf.co" };
            let several = choices.iter().any(|other| {
                other.kind == Kind::Model
                    && other.label == choice.label
                    && !std::ptr::eq(other, *choice)
            });
            let label = match &choice.label {
                Some(label) if !several => label.clone(),
                _ => tag(&choice.model),
            };
            let hashes: Vec<String> = files.values().cloned().collect();
            // A model with this name can have settings of the person. It is never replaced.
            let before = names.len();
            for n in 1..100 {
                let end = if n == 1 { String::new() } else { format!("-{n}") };
                let name = format!("{site}/{}:{label}{end}", chosen.repo);
                match client.holds(&name, &hashes).await? {
                    Some(false) => continue,
                    Some(true) => {}
                    None => {
                        client.create(&name, files).await?;
                        fresh += 1;
                    }
                }
                names.push(name);
                break;
            }
            if names.len() == before {
                return Err(failure("other-file", format!("{site}/{}:{label}", chosen.repo)));
            }
        }
        Ok(json!({ "fresh": fresh, "names": names }))
    }

    /// Every large file that other programs have.
    fn seen(&self) -> Vec<Found> {
        let mut seen = lock(&self.seen);
        if let Some((_, found)) = seen.as_ref().filter(|(at, _)| at.elapsed() < FRESH) {
            return found.clone();
        }
        let places = lock(&self.places).clone();
        let folders = [lmstudio(), ollama(), places.comfyui, cache()].into_iter().flatten();
        let mut found = Vec::new();
        for folder in folders.chain(places.folders) {
            walk(&folder, DEEPEST, &mut found);
        }
        *seen = Some((Instant::now(), found.clone()));
        found
    }

    /// Files that probably have the content of these, by the position in `files`. Equal size is
    /// not enough to be sure, so whoever uses them has to compare the content.
    pub fn candidates(&self, files: &[RepoFile], root: &Path) -> HashMap<usize, PathBuf> {
        if files.iter().all(|file| file.size < SMALLEST) {
            return HashMap::new();
        }
        let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
        for found in self.seen().into_iter().filter(|found| !found.path.starts_with(root)) {
            by_size.entry(found.size).or_default().push(found.path);
        }
        let find = |file: &RepoFile| {
            let found = by_size.get(&file.size).filter(|_| file.size >= SMALLEST)?;
            let hash = file.sha256()?.to_lowercase();
            // Ollama and the cache of Hugging Face use the checksum as the name.
            let is_named = |path: &&PathBuf| named(path).is_some_and(|name| name == hash);
            let other = |path: &&PathBuf| named(path).is_none();
            found.iter().find(is_named).or_else(|| found.iter().find(other)).cloned()
        };
        files.iter().enumerate().filter_map(|(at, file)| Some((at, find(file)?))).collect()
    }

    /// Puts files in place that are already on this computer, if their content is right. Returns
    /// which ones.
    pub async fn reuse(
        &self,
        wanted: Vec<(RepoFile, PathBuf, PathBuf)>,
    ) -> Result<Vec<RepoFile>, Failure> {
        let _turn = self.turn.lock().await;
        let total = wanted.iter().map(|(file, ..)| file.size).sum();
        *lock(&self.work) = Some(Work { total, ..Work::default() });
        let mut done = Vec::new();
        let mut result = Ok(());
        for (file, from, to) in wanted {
            let before = stamp(&from);
            let compare = || dm_huggingface::verify(&from, &file.checksum, |n| self.advance(n));
            match tokio::task::block_in_place(compare) {
                Ok(Some(true)) => {}
                Ok(None) => {
                    result = Err(failure("stopped", ""));
                    break;
                }
                // Something else of the same size, or another program does not let us read it.
                // Then it is downloaded.
                Ok(Some(false)) | Err(_) => continue,
            }
            match tokio::task::block_in_place(|| self.bring(&[(from.clone(), to.clone())], true)) {
                // The other program has written to it in the meantime.
                Ok(()) if before.is_none() || stamp(&from) != before => {
                    let _ = std::fs::remove_file(&to);
                }
                Ok(()) => done.push(file),
                Err(error) => {
                    result = Err(error);
                    break;
                }
            }
        }
        *lock(&self.work) = None;
        result.map(|()| done)
    }
}

fn stamp(path: &Path) -> Option<(u64, std::time::SystemTime)> {
    let about = std::fs::metadata(path).ok()?;
    Some((about.len(), about.modified().ok()?))
}

fn mark_of(path: &Path) -> PathBuf {
    let mut path = path.as_os_str().to_owned();
    path.push(":Zone.Identifier");
    path.into()
}

fn has_extension(file: &RepoFile, wanted: &[&str]) -> bool {
    let end = Path::new(&file.name).extension().and_then(|end| end.to_str());
    end.is_some_and(|end| wanted.iter().any(|one| one.eq_ignore_ascii_case(end)))
}

/// The checksum, if it is the name of the file.
fn named(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let hash = name.strip_prefix("sha256-").unwrap_or(name);
    (hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| hash.to_lowercase())
}

/// What Ollama allows after the colon.
fn tag(text: &str) -> String {
    let allowed = |c: char| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '-' };
    let text: String = text.chars().map(allowed).take(80).collect();
    let text = text.trim_start_matches(['-', '.']);
    if text.is_empty() { "latest".into() } else { text.into() }
}

fn walk(folder: &Path, depth: usize, found: &mut Vec<Found>) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        if found.len() >= MOST {
            return;
        }
        // Does not follow links.
        let Ok(about) = entry.metadata() else { continue };
        if about.is_dir() {
            if depth > 0 {
                walk(&entry.path(), depth - 1, found);
            }
        } else if about.is_file() && about.len() >= SMALLEST {
            found.push(Found { path: entry.path(), size: about.len() });
        }
    }
}

fn about(path: &Path) -> Option<BY_HANDLE_FILE_INFORMATION> {
    use std::os::windows::io::AsRawHandle;
    let file = std::fs::File::open(path).ok()?;
    let mut about = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle belongs to the open file, and the structure lives long enough.
    let result = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut about) };
    (result != 0).then_some(about)
}

/// Whether the file has another name as well, so that deleting this one frees no space.
pub fn is_shared(path: &Path) -> bool {
    about(path).is_some_and(|about| about.nNumberOfLinks > 1)
}

/// Two names for one file.
pub fn is_same_file(a: &Path, b: &Path) -> bool {
    let id =
        |path| about(path).map(|it| (it.dwVolumeSerialNumber, it.nFileIndexHigh, it.nFileIndexLow));
    id(a).is_some_and(|a| Some(a) == id(b))
}

/// The program itself, over its official interface on this computer.
struct Ollama {
    client: reqwest::Client,
    address: String,
}

impl Ollama {
    /// Starts it if it is installed but not running.
    async fn find() -> Result<Self, Failure> {
        let unavailable = || failure("no-ollama", "");
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(300))
            .build()
            .map_err(|_| unavailable())?;
        let set = std::env::var("OLLAMA_HOST").ok().filter(|host| !host.trim().is_empty());
        let address = address(set.as_deref().unwrap_or_default());
        // Its folders would be on another computer, and nobody there has to know what is here.
        let host = reqwest::Url::parse(&address).ok();
        let host = host.as_ref().and_then(|address| address.host_str()).unwrap_or_default();
        if !matches!(host, "localhost" | "[::1]") && !host.starts_with("127.") {
            return Err(failure("ollama-remote", ""));
        }
        let ollama = Self { client, address };
        if ollama.answers().await {
            return Ok(ollama);
        }
        let programs = std::env::var_os("LOCALAPPDATA").ok_or_else(unavailable)?;
        let program = Path::new(&programs).join("Programs").join("Ollama").join("ollama app.exe");
        // In tests nothing outside may be started.
        if set.is_some() || std::env::var_os("DM_HOME").is_some() || !program.is_file() {
            return Err(unavailable());
        }
        std::process::Command::new(program).spawn().map_err(|_| unavailable())?;
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(25) {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if ollama.answers().await {
                return Ok(ollama);
            }
        }
        Err(unavailable())
    }

    async fn answers(&self) -> bool {
        let question = self.client.get(format!("{}/api/version", self.address));
        let answer = question.timeout(Duration::from_secs(3)).send().await;
        answer.is_ok_and(|answer| answer.status().is_success())
    }

    async fn has(&self, hash: &str) -> Result<bool, Failure> {
        let address = format!("{}/api/blobs/sha256:{hash}", self.address);
        let answer = self.client.head(address).send().await;
        let answer = answer.map_err(|error| failure("no-ollama", error.to_string()))?;
        match answer.status().as_u16() {
            200 => Ok(true),
            404 => Ok(false),
            other => Err(failure("ollama-refused", other.to_string())),
        }
    }

    async fn ask(&self, path: &str, question: Value) -> Result<Value, Failure> {
        let request =
            self.client.post(format!("{}{path}", self.address)).body(question.to_string());
        let answer = request.send().await.map_err(|e| failure("no-ollama", e.to_string()))?;
        let status = answer.status();
        let text = answer.text().await.map_err(|e| failure("no-ollama", e.to_string()))?;
        let answer: Value = serde_json::from_str(&text).unwrap_or_default();
        match answer["error"].as_str() {
            Some(error) => Err(failure("ollama-refused", error)),
            None if status.is_success() => Ok(answer),
            None => Err(failure("ollama-refused", status.as_u16().to_string())),
        }
    }

    /// Whether it has a model of this name, and if so, whether that is this content.
    async fn holds(&self, name: &str, hashes: &[String]) -> Result<Option<bool>, Failure> {
        let question = json!({ "model": name }).to_string();
        let request = self.client.post(format!("{}/api/show", self.address)).body(question);
        let answer = request.send().await.map_err(|e| failure("no-ollama", e.to_string()))?;
        match answer.status().as_u16() {
            404 => return Ok(None),
            200 => {}
            other => return Err(failure("ollama-refused", other.to_string())),
        }
        let text = answer.text().await.map_err(|e| failure("no-ollama", e.to_string()))?;
        let about: Value = serde_json::from_str(&text).unwrap_or_default();
        let file = about["modelfile"].as_str().unwrap_or_default();
        Ok(Some(hashes.iter().all(|hash| file.contains(hash.as_str()))))
    }

    /// The folder can be changed in its window. Its own models say where they are.
    async fn blobs(&self) -> Option<PathBuf> {
        let list = self.client.get(format!("{}/api/tags", self.address)).send().await.ok()?;
        let list: Value = serde_json::from_str(&list.text().await.ok()?).ok()?;
        for model in list["models"].as_array().into_iter().flatten().take(3) {
            let Ok(about) = self.ask("/api/show", json!({ "model": model["name"] })).await else {
                continue;
            };
            let from = about["modelfile"].as_str().and_then(|text| {
                let line = text.lines().find_map(|line| line.strip_prefix("FROM "))?;
                let path = Path::new(line.trim().trim_matches('"'));
                named(path)?;
                path.parent().filter(|folder| folder.is_dir()).map(Path::to_owned)
            });
            if from.is_some() {
                return from;
            }
        }
        let blobs = ollama()?.join("blobs");
        std::fs::create_dir_all(&blobs).ok()?;
        Some(blobs)
    }

    /// The files with their checksums.
    async fn create(&self, name: &str, files: &HashMap<String, String>) -> Result<(), Failure> {
        let files: HashMap<_, _> =
            files.iter().map(|(name, hash)| (name, format!("sha256:{hash}"))).collect();
        let question = json!({ "model": name, "files": files, "stream": false });
        self.ask("/api/create", question).await.map(drop)
    }
}

/// `OLLAMA_HOST` can be a bare name, a port, or an address that only servers understand.
fn address(host: &str) -> String {
    let host = host.trim().trim_end_matches('/');
    let (scheme, rest) = host.split_once("://").unwrap_or(("http", host));
    let (name, port) = match rest.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => (name, port),
        _ => (rest, "11434"),
    };
    let name = if matches!(name, "" | "0.0.0.0" | "[::]") { "127.0.0.1" } else { name };
    format!("{scheme}://{name}:{port}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn understands_the_address() {
        let all = ["", "0.0.0.0", "127.0.0.1:11500", ":8080", "https://x.test/"].map(address);
        let wanted = [
            "http://127.0.0.1:11434",
            "http://127.0.0.1:11434",
            "http://127.0.0.1:11500",
            "http://127.0.0.1:8080",
            "https://x.test:11434",
        ];
        assert_eq!(all, wanted);
    }

    #[test]
    fn makes_tags() {
        assert_eq!((tag("My Model (v2)"), tag("--")), ("My-Model--v2-".into(), "latest".into()));
    }

    #[test]
    fn links_or_asks_before_copying() {
        let folder = std::env::temp_dir().join(format!("dm-apps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let (from, to) = (folder.join("a.gguf"), folder.join("x").join("b.gguf"));
        std::fs::write(&from, "content").unwrap();
        let apps = Apps::open(&folder);
        let file = RepoFile {
            path: "a.gguf".into(),
            size: 7,
            checksum: Checksum::Sha256(
                "ed7002b439e9ac845f22357d822bac1444730fbdb6016d3ec9432297b9ec9f73".into(),
            ),
            url: String::new(),
            folder: PathBuf::new(),
            name: "a.gguf".into(),
        };
        assert!(!is_shared(&from));
        assert_eq!(apps.put(vec![(&file, from.clone(), to.clone())], false).unwrap(), 1);
        assert!(is_shared(&from) && is_shared(&to));
        // The second time there is nothing to do, and other content stays what it is.
        assert_eq!(apps.put(vec![(&file, from.clone(), to.clone())], false).unwrap(), 0);
        let other = folder.join("other.gguf");
        std::fs::write(&other, "something else").unwrap();
        let result = apps.put(vec![(&file, from.clone(), other.clone())], true).unwrap_err();
        assert_eq!(result.kind, "other-file");
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "something else");
        let copied = folder.join("copy.gguf");
        apps.copy(&from, &copied).unwrap();
        assert!(!is_shared(&copied));
        // A complete copy is as good as a link, other content of the same size is not.
        let again = vec![(&file, from.clone(), copied.clone())];
        assert_eq!(apps.put(again.clone(), false).unwrap(), 0);
        std::fs::write(&copied, "CONTENT").unwrap();
        assert_eq!(apps.put(again, false).unwrap_err().kind, "other-file");
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
