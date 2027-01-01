// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Small command line front end, used for trying the engine and for the crash tests.
//!
//! Repeating a command continues whatever was interrupted.

mod options;
mod repo;
mod session;
mod text;

use std::error::Error;
use std::io::Read;
use std::path::Path;
use std::process::ExitCode;

use dm_huggingface::Depth;
use options::Options;
use session::{Outcome, Session};

const USAGE: &str = "Usage:
  dm-cli get <link> <folder> [sha256]            downloads one file
  dm-cli batch <list.txt> <folder>               downloads every link in the file (-: pasted text)
  dm-cli repo-list <repository> [filter]         shows the files of a Hugging Face repository
  dm-cli repo-get <repository> <folder> [filter]     downloads the missing files
  dm-cli repo-check <repository> <folder> [filter]   compares the folder with the repository
  dm-cli repo-repair <repository> <folder> [filter]  downloads missing and damaged files again
  dm-cli repo-updates <folder>                   shows whether the repositories have new versions
  dm-cli repo-update <folder>                    downloads new, changed and missing files
Example of a filter: \"*Q4_K_M*.gguf\"

Options:
  --speed 2.5            at most 2.5 MB per second
  --hours 01:00-08:00    pauses downloads outside these hours
  --outside-speed 1      limits downloads to 1 MB per second outside these hours instead
  --parallel 3           how many files download at once
  --shutdown             turns the computer off when finished (Ctrl+C within 60 seconds cancels it)
  --again                downloads even if the file is already in another folder
  --data <folder>        where the download list is kept; sharing one reveals duplicates";

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(Outcome::Done(true)) => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<Outcome, Box<dyn Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let (mut plain, options) = options::parse(&arguments)?;
    // The filter at the end may be left out.
    let takes_filter = match plain.first() {
        Some(&"repo-list") => 2,
        Some(&("repo-get" | "repo-check" | "repo-repair")) => 3,
        _ => 0,
    };
    if plain.len() == takes_filter {
        plain.push("");
    }
    let outcome = match plain[..] {
        ["get", url, folder] => get(url, Path::new(folder), None, &options).await?,
        ["get", url, folder, sha256] => get(url, Path::new(folder), Some(sha256), &options).await?,
        ["batch", list, folder] => batch(list, Path::new(folder), &options).await?,
        ["repo-get", link, folder, filter] => {
            repo::fetch(link, Path::new(folder), filter, Depth::Size, &options).await?
        }
        ["repo-repair", link, folder, filter] => {
            repo::fetch(link, Path::new(folder), filter, Depth::Content, &options).await?
        }
        ["repo-update", folder] => repo::update(Path::new(folder), true, &options).await?,
        // These download nothing, so they never shut the computer down.
        ["repo-list", link, filter] => return repo::show(link, filter).await,
        ["repo-check", link, folder, filter] => {
            return repo::check(link, Path::new(folder), filter).await;
        }
        ["repo-updates", folder] => return repo::update(Path::new(folder), false, &options).await,
        _ => {
            eprintln!("{USAGE}");
            return Ok(Outcome::Done(false));
        }
    };
    if options.shut_down && outcome != Outcome::Interrupted {
        session::shut_down().await?;
    }
    Ok(outcome)
}

async fn get(
    url: &str,
    folder: &Path,
    sha256: Option<&str>,
    options: &Options,
) -> Result<Outcome, Box<dyn Error>> {
    let session = Session::open(folder, options)?;
    fetch_links(&session, &[url.to_owned()], folder, sha256).await
}

async fn batch(list: &str, folder: &Path, options: &Options) -> Result<Outcome, Box<dyn Error>> {
    let text = if list == "-" {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text)?;
        text
    } else {
        String::from_utf8_lossy(&std::fs::read(list)?).into_owned()
    };
    let links = dm_engine::links_in_text(&text);
    if links.is_empty() {
        return Err("There are no links in the list.".into());
    }
    println!("Links found: {}", links.len());
    let session = Session::open(folder, options)?;
    fetch_links(&session, &links, folder, None).await
}

async fn fetch_links(
    session: &Session<'_>,
    links: &[String],
    folder: &Path,
    sha256: Option<&str>,
) -> Result<Outcome, Box<dyn Error>> {
    let mut jobs = Vec::new();
    for link in links {
        if let Some(copy) = session.existing_copy(link, sha256, None)? {
            println!("Skipped, there is a copy at: {}", copy.display());
            println!("Add --again to download it anyway.");
            continue;
        }
        let id = session.prepare(link, folder, None, sha256).await?;
        // Without the query, which may contain an access token.
        let name = link.split(['?', '#']).next().unwrap_or_default();
        jobs.push((id, name.rsplit('/').next().unwrap_or(name).to_owned()));
    }
    session
        .work(jobs, |info| {
            if let Some(path) = &info.final_path {
                println!("Finished: {}", path.display());
            }
            Ok(true)
        })
        .await
}
