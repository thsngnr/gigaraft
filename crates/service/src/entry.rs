// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! One row in the interface: a single download, or all files of a set together.

use dm_engine::{DownloadId, DownloadInfo, Engine, ErrorKind, Result, Status};
use dm_huggingface::Source;
use serde_json::{Value, json};

use crate::repository::sites;

pub struct Entry<'a> {
    pub id: DownloadId,
    files: Vec<&'a DownloadInfo>,
}

/// In the order in which they were added.
pub fn entries(list: &[DownloadInfo]) -> Vec<Entry<'_>> {
    let mut entries: Vec<Entry> = Vec::new();
    for info in list {
        let id = info.set.as_ref().map_or(info.id, |set| set.id);
        match entries.iter_mut().find(|entry| entry.id == id) {
            Some(entry) => entry.files.push(info),
            None => entries.push(Entry { id, files: vec![info] }),
        }
    }
    entries
}

impl Entry<'_> {
    /// The status that matters most to the user.
    pub fn status(&self) -> Status {
        let order = [
            Status::Downloading,
            Status::Finalizing,
            Status::Waiting,
            Status::Failed,
            Status::Paused,
            Status::Queued,
        ];
        let has = |status: &Status| self.files.iter().any(|file| file.status == *status);
        order.into_iter().find(has).unwrap_or(Status::Completed)
    }

    pub fn downloaded(&self) -> u64 {
        self.files.iter().map(|file| file.downloaded).sum()
    }

    /// How far the comparison with the checksums is, in percent.
    fn checked(&self) -> Option<u64> {
        let files = || self.files.iter().filter(|file| file.status == Status::Finalizing);
        let total: u64 = files().map(|file| file.total.unwrap_or_default()).sum();
        let done: u64 = files().map(|file| file.checked).sum();
        (self.status() == Status::Finalizing).then(|| done * 100 / total.max(1))
    }

    pub fn unfinished(&self) -> usize {
        self.files.iter().filter(|file| file.status != Status::Completed).count()
    }

    pub fn name(&self) -> &str {
        let first = self.files[0];
        first.set.as_ref().map_or_else(|| file_name(first), |set| &set.name)
    }

    pub fn total(&self) -> Option<u64> {
        self.files.iter().map(|file| file.total.or(file.expected)).sum()
    }

    /// The link itself is left out, because it may contain an access token.
    /// `kept` is what was already there when the service continued an interrupted download,
    /// `starts_at` the minute of the day for which the queue waits.
    pub fn describe(&self, speed: u64, kept: Option<u64>, starts_at: Option<u16>) -> Value {
        let status = self.status();
        let first = self.files[0];
        // Parts can come from different sites. The one that is still needed counts.
        let unfinished = self.files.iter().find(|file| file.status != Status::Completed);
        let site =
            address(unfinished.unwrap_or(&self.files[0])).split('/').nth(2).unwrap_or_default();
        let error =
            self.files.iter().filter(|file| file.status == status).find_map(|f| f.error.as_ref());
        let done = self.files.iter().filter(|file| file.status == Status::Completed).count();
        json!({
            "id": self.id,
            "name": self.name(),
            "site": site.rsplit('@').next(),
            "status": status.as_str(),
            "error": error.map(|error| error.kind.as_str()),
            "detail": error.map(|error| &error.detail),
            "folder": first.directory,
            "path": first.final_path,
            "total": self.total(),
            "downloaded": self.downloaded(),
            "speed": speed,
            "resumable": self.files.iter().all(|f| f.resumable || f.status != Status::Downloading),
            "files": self.files.len(),
            "filesDone": done,
            "kept": kept,
            "checked": self.checked(),
            "startsAt": starts_at.filter(|_| {
                let hurried = self.files.iter().any(|file| file.hurried);
                status == Status::Waiting && error.is_none() && !hurried
            }),
            "canSwitch": self.switchable().next().is_some(),
            "verifiable": self.files.iter().all(|f| f.sha256.is_some() || f.git_blob.is_some()),
        })
    }

    /// How many files have arrived, but are no longer there.
    pub fn gone(&self) -> usize {
        self.files.iter().filter(|file| is_gone(file)).count()
    }

    /// What the row consists of. Only sent on request, because it can be thousands of files.
    pub fn files(&self) -> Value {
        let describe = |file: &&DownloadInfo| {
            json!({
                "name": file_name(file),
                "status": file.status.as_str(),
                "total": file.total.or(file.expected),
                "downloaded": file.downloaded,
                "gone": is_gone(file),
            })
        };
        self.files.iter().map(describe).collect()
    }

    pub async fn pause(&self, engine: &Engine) -> Result<()> {
        // From the end, or each pause would let the next one in the queue begin.
        for file in self.files.iter().rev().filter(|file| is_busy(file.status)) {
            engine.pause(file.id).await?;
        }
        Ok(())
    }

    pub fn resume(&self, engine: &Engine) -> Result<()> {
        self.files.iter().try_for_each(|file| engine.enqueue(file.id))
    }

    pub fn hurry(&self, engine: &Engine) -> Result<()> {
        self.files.iter().try_for_each(|file| engine.hurry(file.id))
    }

    /// Unfinished files that another site may have as well.
    pub fn switchable(&self) -> impl Iterator<Item = (&DownloadInfo, Source)> {
        self.files.iter().filter(|file| file.status != Status::Completed).filter_map(|file| {
            file.sha256.as_ref()?;
            Some((*file, Source::of(sites(), &file.url)?))
        })
    }

    /// Only the files for which continuing makes no sense begin again.
    pub fn restart(&self, engine: &Engine) -> Result<()> {
        let hopeless = |file: &DownloadInfo| {
            let kind = file.error.as_ref().map(|error| error.kind);
            matches!(kind, Some(ErrorKind::HashMismatch | ErrorKind::RemoteChanged))
        };
        for file in &self.files {
            if self.files.len() == 1 || hopeless(file) {
                engine.restart(file.id)?;
            } else {
                engine.enqueue(file.id)?;
            }
        }
        Ok(())
    }

    pub async fn remove(&self, engine: &Engine) -> Result<()> {
        for file in self.files.iter().rev() {
            engine.remove(file.id).await?;
        }
        Ok(())
    }
}

/// The link without the part that may contain an access token.
fn address(file: &DownloadInfo) -> &str {
    file.url.split(['?', '#']).next().unwrap_or_default()
}

fn file_name(file: &DownloadInfo) -> &str {
    let from_link = || address(file).rsplit('/').find(|part| !part.is_empty()).unwrap_or_default();
    file.file_name.as_deref().unwrap_or_else(from_link)
}

/// Somebody has deleted, moved or renamed it. A disk that is not connected says nothing about that.
fn is_gone(file: &DownloadInfo) -> bool {
    let path = file.final_path.as_deref().filter(|_| file.status == Status::Completed);
    path.is_some_and(|path| {
        let is_gone = match std::fs::metadata(path) {
            Ok(about) => !about.is_file(),
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        };
        is_gone && path.ancestors().last().is_some_and(std::path::Path::is_dir)
    })
}

pub fn is_busy(status: Status) -> bool {
    matches!(status, Status::Waiting | Status::Downloading | Status::Finalizing)
}
