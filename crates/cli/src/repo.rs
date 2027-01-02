// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Whole Hugging Face repositories: list, download, compare with a folder, repair, update.

use std::collections::HashMap;
use std::error::Error;
use std::io::{IsTerminal, Write};
use std::path::Path;

use dm_engine::Status;
use dm_huggingface::{Changes, Depth, ENDPOINT, Library, Repo, RepoFile, State};

use crate::options::Options;
use crate::session::{Outcome, Session};
use crate::text;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

async fn load(link: &str, filter: &str) -> Result<Repo> {
    // The variable that the site's own tools use for mirrors.
    let endpoint = std::env::var("HF_ENDPOINT").unwrap_or_else(|_| ENDPOINT.into());
    let mut repo =
        dm_huggingface::list(&endpoint, link).await.map_err(|e| text::explain_repo(&e))?;
    repo.select(filter);
    if repo.files.is_empty() {
        return Err("No file matches the filter.".into());
    }
    println!(
        "{}: files: {}, size: {}",
        repo.name,
        repo.files.len(),
        text::size(repo.files.iter().map(|file| file.size).sum())
    );
    if repo.needs_login {
        println!("Warning: this repository needs a login. Some files may fail to download.");
    }
    Ok(repo)
}

pub async fn show(link: &str, filter: &str) -> Result<Outcome> {
    for file in load(link, filter).await?.files {
        println!("{:>12}  {}", text::size(file.size), file.path);
    }
    Ok(Outcome::Done(true))
}

pub async fn check(link: &str, folder: &Path, filter: &str) -> Result<Outcome> {
    let repo = load(link, filter).await?;
    let results = compare(&repo, folder, Depth::Content)?;
    Ok(Outcome::Done(results.iter().all(|(_, state)| *state == State::Good)))
}

fn compare<'a>(repo: &'a Repo, folder: &Path, depth: Depth) -> Result<Vec<(&'a RepoFile, State)>> {
    let mut results = Vec::new();
    let show_progress = depth == Depth::Content && std::io::stdout().is_terminal();
    for (i, file) in repo.files.iter().enumerate() {
        if show_progress {
            print!("\rChecking: {}/{}", i + 1, repo.files.len());
            std::io::stdout().flush()?;
        }
        results.push((file, dm_huggingface::check(folder, file, depth)?));
    }
    if show_progress {
        println!();
    }
    let count = |wanted| results.iter().filter(|(_, state)| *state == wanted).count();
    println!(
        "{} {}, {} missing, {} wrong size, {} damaged",
        count(State::Good),
        if depth == Depth::Content { "intact" } else { "present" },
        count(State::Missing),
        count(State::WrongSize),
        count(State::Damaged)
    );
    for (file, state) in &results {
        let label = match state {
            State::Good => continue,
            State::Missing => "missing",
            State::WrongSize => "wrong size",
            State::Damaged => "damaged",
        };
        println!("  {label}: {}", file.path);
    }
    Ok(results)
}

/// Downloads what is missing. With `Depth::Content` it also replaces damaged files.
pub async fn fetch(
    link: &str,
    folder: &Path,
    filter: &str,
    depth: Depth,
    options: &Options,
) -> Result<Outcome> {
    let repo = load(link, filter).await?;
    let session = Session::open(folder, options)?;
    let results = compare(&repo, folder, depth)?;
    let repair = depth == Depth::Content;
    let wanted = results
        .iter()
        .filter(|(_, state)| *state == State::Missing || (repair && *state != State::Good))
        .map(|(file, _)| (*file).clone())
        .collect();

    let mut delivery = Delivery { repo: &repo, filter, folder, suffix: ".damaged" };
    let mut library = Library::open(folder)?;
    // Only a checksum proves which version a file is.
    for (file, _) in results.iter().filter(|(_, state)| repair && *state == State::Good) {
        library.record(&repo, filter, file)?;
    }
    let outcome = delivery.run(&session, &mut library, wanted).await?;
    let untouched = !repair && results.iter().any(|(_, state)| *state == State::WrongSize);
    if untouched {
        println!("Files with a wrong size were left alone. Use repo-repair to replace them.");
    }
    Ok(conclude(outcome, !untouched))
}

/// Shows which downloaded repositories have changed. With `download` it also fetches the
/// new versions.
pub async fn update(folder: &Path, download: bool, options: &Options) -> Result<Outcome> {
    let mut library = Library::open(folder)?;
    if library.projects.is_empty() {
        return Err("No repository was downloaded to this folder.".into());
    }
    let session = if download { Some(Session::open(folder, options)?) } else { None };
    let mut complete = true;
    let projects: Vec<_> =
        library.projects.iter().map(|p| (p.link.clone(), p.filter.clone())).collect();
    for (at, (link, filter)) in projects.iter().enumerate() {
        let repo = match load(link, filter).await {
            Ok(repo) => repo,
            Err(error) => {
                eprintln!("{link}: {error}");
                complete = false;
                continue;
            }
        };
        let changes = library.projects[at].changes(&repo, folder)?;
        describe(&changes);
        let Some(session) = &session else { continue };

        let mut wanted = Vec::new();
        for file in changes.updated.into_iter().chain(changes.added).chain(changes.lost) {
            // The user may have brought the new version here in another way.
            if dm_huggingface::check(folder, &file, Depth::Content)? == State::Good {
                library.record(&repo, filter, &file)?;
            } else {
                wanted.push(file);
            }
        }
        let mut delivery = Delivery { repo: &repo, filter, folder, suffix: ".old" };
        match delivery.run(session, &mut library, wanted).await? {
            Outcome::Done(good) => complete &= good,
            Outcome::Interrupted => return Ok(Outcome::Interrupted),
        }
    }
    Ok(if download { conclude(Outcome::Done(complete), true) } else { Outcome::Done(complete) })
}

fn describe(changes: &Changes) {
    if changes.is_empty() {
        println!("  Up to date.");
        return;
    }
    let size = changes
        .updated
        .iter()
        .chain(&changes.added)
        .chain(&changes.lost)
        .map(|file| file.size)
        .sum();
    println!(
        "  {} updated, {} new, {} missing in the folder, to download: {}",
        changes.updated.len(),
        changes.added.len(),
        changes.lost.len(),
        text::size(size)
    );
    for file in &changes.lost {
        println!("  missing: {} ({})", file.path, text::size(file.size));
    }
    for file in &changes.updated {
        println!("  updated: {} ({})", file.path, text::size(file.size));
    }
    for file in &changes.added {
        println!("  new: {} ({})", file.path, text::size(file.size));
    }
    for path in &changes.removed {
        println!("  removed from the repository, yours is kept: {path}");
    }
}

fn conclude(outcome: Outcome, rest_is_good: bool) -> Outcome {
    let Outcome::Done(good) = outcome else { return outcome };
    let complete = good && rest_is_good;
    println!(
        "{}",
        if complete { "Everything is complete." } else { "Some files could not be completed." }
    );
    Outcome::Done(complete)
}

struct Delivery<'a> {
    repo: &'a Repo,
    filter: &'a str,
    folder: &'a Path,
    /// Added to the name of a file that is being replaced.
    suffix: &'a str,
}

impl Delivery<'_> {
    async fn run(
        &mut self,
        session: &Session<'_>,
        library: &mut Library,
        wanted: Vec<RepoFile>,
    ) -> Result<Outcome> {
        let mut complete = true;
        let mut missing = Vec::new();
        for file in wanted {
            let target = file.location(self.folder);
            // Copies of the small files are not worth a question.
            let copy = match file.sha256() {
                Some(hash) => session.existing_copy(&file.url, Some(hash), Some(&target))?,
                None => None,
            };
            if let Some(copy) = copy {
                println!("  Skipped, there is a copy at: {}", copy.display());
                println!("  Add --again to download it anyway.");
                complete = false;
            } else {
                missing.push(file);
            }
        }
        self.check_space(session, &missing)?;

        let mut jobs = Vec::new();
        let mut files = HashMap::new();
        for file in missing {
            let folder = self.folder.join(&file.folder);
            let id = session.prepare(&file.url, &folder, Some(&file.name), file.sha256()).await?;
            jobs.push((id, file.path.clone()));
            files.insert(id, file);
        }
        let outcome = session
            .work(jobs, |info| {
                let file = &files[&info.id];
                let arrived =
                    info.final_path.as_deref().ok_or("the path of the file is missing")?;
                let good = self.put_in_place(file, arrived)?;
                if good {
                    library.record(self.repo, self.filter, file)?;
                }
                Ok(good)
            })
            .await?;
        Ok(match outcome {
            Outcome::Done(good) => Outcome::Done(good && complete),
            Outcome::Interrupted => Outcome::Interrupted,
        })
    }

    fn check_space(&self, session: &Session<'_>, files: &[RepoFile]) -> Result<()> {
        let list = session.engine.list()?;
        let ready: u64 = list
            .iter()
            .filter(|d| {
                d.status != Status::Completed
                    && files.iter().any(|f| {
                        f.url == d.url
                            || (f.sha256().is_some() && f.sha256() == d.sha256.as_deref())
                    })
            })
            .map(|download| download.downloaded)
            .sum();
        let needed = files.iter().map(|file| file.size).sum::<u64>().saturating_sub(ready);
        let free = dm_engine::free_space(self.folder)?;
        if needed > free {
            let (needed, free) = (text::size(needed), text::size(free));
            return Err(format!(
                "Not enough space: {needed} needed, {free} free. Nothing was downloaded."
            )
            .into());
        }
        Ok(())
    }

    fn put_in_place(&self, file: &RepoFile, arrived: &Path) -> Result<bool> {
        let target = std::path::absolute(file.location(self.folder))?;
        if arrived != target {
            if let Some(aside) = dm_huggingface::move_aside(&target, self.suffix)? {
                println!("The earlier file was kept: {}", aside.display());
            }
            dm_engine::move_new(arrived, &target)?;
        }
        // The engine has already verified the large files; the small ones have a different
        // kind of checksum.
        let depth = if file.sha256().is_some() { Depth::Size } else { Depth::Content };
        let good = dm_huggingface::check(self.folder, file, depth)? == State::Good;
        if !good {
            eprintln!(
                "The file differs from the one in the repository. Try again with repo-repair."
            );
        }
        Ok(good)
    }
}
