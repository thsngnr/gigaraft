// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Runs downloads through the queue and tells the user what is happening.

use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use dm_engine::{DownloadId, DownloadInfo, Engine, ErrorKind, NewDownload, Status};

use crate::options::Options;
use crate::text;

const REFRESH: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Whether everything is complete.
    Done(bool),
    Interrupted,
}

pub struct Session<'a> {
    pub engine: Engine,
    pub options: &'a Options,
}

impl<'a> Session<'a> {
    pub fn open(folder: &Path, options: &'a Options) -> Result<Self, Box<dyn Error>> {
        let data = options.data.as_deref().unwrap_or(folder);
        std::fs::create_dir_all(folder)?;
        std::fs::create_dir_all(data)?;
        let engine = Engine::open(&data.join("downloads.db"), dm_engine::Options::default())?;
        engine.set_rules(options.rules.clone());
        Ok(Self { engine, options })
    }

    /// Finds the interrupted download of this file or adds a new one.
    pub async fn prepare(
        &self,
        url: &str,
        folder: &Path,
        name: Option<&str>,
        sha256: Option<&str>,
    ) -> Result<DownloadId, Box<dyn Error>> {
        let folder = std::path::absolute(folder)?;
        for old in self.engine.list()? {
            // The address also names the version, but the file can be the same in many of them.
            let equal = |a: Option<&str>, b: Option<&str>| {
                a.zip(b).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b.trim()))
            };
            let same_file =
                equal(old.sha256.as_deref(), sha256) && old.file_name.as_deref() == name;
            if (old.url != url && !same_file)
                || old.directory != folder
                || old.status == Status::Completed
            {
                continue;
            }
            if old.url != url {
                self.engine.refresh_url(old.id, url)?;
            }
            match (old.sha256.as_deref(), sha256) {
                (None, Some(sha256)) => self.engine.expect_sha256(old.id, sha256)?,
                (Some(old_hash), Some(new)) if !old_hash.eq_ignore_ascii_case(new.trim()) => {
                    // Belongs to an earlier version that the site no longer offers.
                    self.engine.remove(old.id).await?;
                    continue;
                }
                _ => {}
            }
            return Ok(old.id);
        }
        Ok(self.engine.add(NewDownload {
            url: url.into(),
            directory: folder,
            file_name: name.map(Into::into),
            sha256: sha256.map(Into::into),
            ..NewDownload::default()
        })?)
    }

    /// Where the same file already is, outside of `target`.
    pub fn existing_copy(
        &self,
        url: &str,
        sha256: Option<&str>,
        target: Option<&Path>,
    ) -> Result<Option<PathBuf>, Box<dyn Error>> {
        if self.options.again {
            return Ok(None);
        }
        let target = target.map(std::path::absolute).transpose()?;
        let found = self.engine.duplicates(url, sha256)?.into_iter();
        Ok(found
            .filter(|other| other.status == Status::Completed)
            .filter_map(|other| other.final_path)
            .find(|path| Some(path) != target.as_ref()))
    }

    /// Downloads everything in `jobs`. `arrived` is called for each finished file and says
    /// whether it is good.
    pub async fn work(
        &self,
        jobs: Vec<(DownloadId, String)>,
        mut arrived: impl FnMut(&DownloadInfo) -> Result<bool, Box<dyn Error>>,
    ) -> Result<Outcome, Box<dyn Error>> {
        let engine = &self.engine;
        let total = jobs.len();
        let mut names: HashMap<DownloadId, String> = jobs.iter().cloned().collect();
        let already: u64 = self.bytes(&names)?;
        if already > 0 {
            println!("Kaldığı yerden devam ediyor: {} hazır", text::size(already));
        }
        for (id, _) in &jobs {
            engine.enqueue(*id)?;
        }

        let mut all_good = true;
        let mut restarted = HashSet::new();
        let mut complaints: HashMap<DownloadId, ErrorKind> = HashMap::new();
        let mut told_hours = false;
        let mut speed = Speed::new(already);
        while !names.is_empty() {
            let list: Vec<_> =
                engine.list()?.into_iter().filter(|info| names.contains_key(&info.id)).collect();
            for info in &list {
                let name = &names[&info.id];
                let good = match (info.status, &info.error) {
                    (Status::Completed, _) => arrived(info)?,
                    (Status::Failed, Some(error)) => {
                        clear_line();
                        eprintln!("{name}: {}", text::explain(error));
                        let start_over = matches!(
                            error.kind,
                            ErrorKind::HashMismatch | ErrorKind::RemoteChanged
                        );
                        if start_over && restarted.insert(info.id) {
                            println!("{name}: baştan indiriliyor");
                            engine.restart(info.id)?;
                            continue;
                        }
                        false
                    }
                    (Status::Waiting, Some(error)) => {
                        if complaints.insert(info.id, error.kind) != Some(error.kind) {
                            clear_line();
                            println!("{name}: {} Sonra yeniden denenecek.", text::explain(error));
                        }
                        continue;
                    }
                    _ => continue,
                };
                clear_line();
                let left = names.len() - 1;
                let mark = if good { "tamam" } else { "olmadı" };
                println!("[{}/{total}] {name}: {mark}", total - left);
                all_good &= good;
                names.remove(&info.id);
            }
            let idle =
                list.iter().all(|info| info.status == Status::Waiting && info.error.is_none());
            if let Some(hours) = self.options.rules.hours.filter(|_| idle && !names.is_empty())
                && !std::mem::replace(&mut told_hours, true)
            {
                println!("Saat {} bekleniyor.", text::clock(hours.from));
            }
            speed.show(&list);
            tokio::select! {
                () = tokio::time::sleep(REFRESH) => {}
                _ = tokio::signal::ctrl_c() => {
                    engine.shutdown().await;
                    clear_line();
                    println!("Durduruldu. Aynı komut kaldığı yerden devam eder.");
                    return Ok(Outcome::Interrupted);
                }
            }
        }
        clear_line();
        Ok(Outcome::Done(all_good))
    }

    fn bytes(&self, names: &HashMap<DownloadId, String>) -> Result<u64, Box<dyn Error>> {
        let list = self.engine.list()?;
        Ok(list.iter().filter(|i| names.contains_key(&i.id)).map(|i| i.downloaded).sum())
    }
}

struct Speed {
    since: Instant,
    before: u64,
    text: String,
}

impl Speed {
    fn new(before: u64) -> Self {
        Self { since: Instant::now(), before, text: String::new() }
    }

    fn show(&mut self, list: &[DownloadInfo]) {
        if !std::io::stdout().is_terminal() {
            return;
        }
        let now: u64 = list.iter().map(|info| info.downloaded).sum();
        let seconds = self.since.elapsed().as_secs_f64();
        if seconds >= 2.0 || now < self.before {
            let rate = now.saturating_sub(self.before) as f64 / seconds;
            *self = Self {
                since: Instant::now(),
                before: now,
                text: format!(", saniyede {}", text::size(rate as u64)),
            };
        }
        let total = list.iter().filter_map(|info| info.total).sum::<u64>();
        print!("\r  {} / {}{}        ", text::size(now), text::size(total), self.text);
        let _ = std::io::stdout().flush();
    }
}

fn clear_line() {
    if std::io::stdout().is_terminal() {
        print!("\r{:60}\r", "");
    }
}

/// Leaves a minute to change one's mind, then turns the computer off.
pub async fn shut_down() -> std::io::Result<()> {
    println!("Bilgisayar 60 saniye sonra kapanacak. Vazgeçmek için Ctrl+C.");
    tokio::select! {
        () = tokio::time::sleep(Duration::from_secs(60)) => {
            dm_engine::turn_off()?;
        }
        _ = tokio::signal::ctrl_c() => println!("Kapatılmayacak."),
    }
    Ok(())
}
