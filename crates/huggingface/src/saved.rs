// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Remembers which version of each file a folder holds, to notice new versions later.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Checksum, Depth, Repo, RepoFile, State, check, is_description};

const FILE: &str = ".model-library.json";

/// Everything that was downloaded into one folder.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Library {
    pub projects: Vec<Project>,
    #[serde(skip)]
    path: PathBuf,
}

/// A repository, or the selected part of it.
#[derive(Debug, Serialize, Deserialize)]
pub struct Project {
    pub link: String,
    pub filter: String,
    /// Checksums of the versions in the folder, by path.
    files: BTreeMap<String, String>,
}

#[derive(Debug, Default)]
pub struct Changes {
    pub updated: Vec<RepoFile>,
    /// New in the repository, or never downloaded completely.
    pub added: Vec<RepoFile>,
    /// Unchanged in the repository, but deleted or cut short in the folder.
    pub lost: Vec<RepoFile>,
    /// No longer offered. The local files stay.
    pub removed: Vec<String>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.updated.is_empty()
            && self.added.is_empty()
            && self.lost.is_empty()
            && self.removed.is_empty()
    }
}

impl Library {
    pub fn open(folder: &Path) -> io::Result<Self> {
        let path = folder.join(FILE);
        let mut library: Self = match std::fs::read(&path) {
            Ok(text) => serde_json::from_slice(&text)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(error) => return Err(error),
        };
        library.path = path;
        Ok(library)
    }

    /// Notes that the folder now holds this version of the file.
    pub fn record(&mut self, repo: &Repo, filter: &str, file: &RepoFile) -> io::Result<()> {
        let known = |p: &Project| p.link == repo.link && p.filter == filter;
        let at = self.projects.iter().position(known).unwrap_or_else(|| {
            self.projects.push(Project {
                link: repo.link.clone(),
                filter: filter.into(),
                files: BTreeMap::new(),
            });
            self.projects.len() - 1
        });
        let version = version(file).to_owned();
        if self.projects[at].files.insert(file.path.clone(), version.clone()) == Some(version) {
            return Ok(());
        }
        self.save()
    }

    fn save(&self) -> io::Result<()> {
        // Replaced in one step, so that a crash leaves either the old or the new list.
        let text = serde_json::to_vec_pretty(self)?;
        for n in 0.. {
            // Never a name that is already taken: that file could belong to the user.
            let new = self.path.with_extension(format!("{n}.new"));
            let mut file = match File::create_new(&new) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            };
            file.write_all(&text)?;
            file.sync_all()?;
            drop(file);
            return std::fs::rename(new, &self.path);
        }
        Ok(())
    }
}

impl Project {
    /// Compares with a freshly loaded `repo` that has the same filter applied. Damage that
    /// does not change the size of a file is only found by `check`. A new description alone is
    /// not a new version.
    pub fn changes(&self, repo: &Repo, folder: &Path) -> io::Result<Changes> {
        let mut changes = Changes::default();
        for file in &repo.files {
            match self.files.get(&file.path) {
                Some(known) if known == version(file) => {
                    if check(folder, file, Depth::Size)? != State::Good {
                        changes.lost.push(file.clone());
                    }
                }
                Some(_) => changes.updated.push(file.clone()),
                None => changes.added.push(file.clone()),
            }
        }
        let offered = |path: &String| repo.files.iter().any(|file| file.path == *path);
        changes.removed = self.files.keys().filter(|path| !offered(path)).cloned().collect();
        let news = changes.updated.iter().chain(&changes.added).map(|file| &file.path);
        if news.chain(&changes.removed).all(|path| is_description(path)) {
            changes.updated.clear();
            changes.added.clear();
            changes.removed.clear();
        }
        Ok(changes)
    }
}

fn version(file: &RepoFile) -> &str {
    match &file.checksum {
        Checksum::Sha256(hash) | Checksum::GitBlob(hash) => hash,
    }
}
