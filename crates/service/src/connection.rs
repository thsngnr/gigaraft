// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Talks to one user interface.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use dm_engine::{DownloadId, DownloadInfo, Engine, NewDownload};
use dm_huggingface::Target;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::ending::Ending;
use crate::entry::{Entry, entries};
use crate::library::Library;
use crate::machine::Machine;
use crate::monitor::Snapshot;
use crate::pipe::Listener;
use crate::protocol::{self, Command, Failure, Request};
use crate::{Service, repository, sizes};
use dm_huggingface::RepoFile;

pub async fn accept(mut listener: Listener, service: &'static Service) {
    loop {
        let client = listener.accept().await;
        // Counted at once, or the service could end before the task below begins.
        let attendance = service.monitor.attend();
        tokio::spawn(async move {
            let _attendance = attendance;
            // An error only means that this client is gone.
            let _ = serve(client, service).await;
        });
    }
}

async fn serve(client: NamedPipeServer, service: &'static Service) -> io::Result<()> {
    let (reader, mut writer) = tokio::io::split(client);
    let mut lines = BufReader::new(reader).lines();
    let (replies, mut replied) = mpsc::unbounded_channel();
    let mut updates = service.monitor.subscribe();
    updates.mark_changed();
    let mut greeted = false;
    let mut known = None;
    loop {
        let mut last = false;
        let message = tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else { return Ok(()) };
                match serde_json::from_str(&line) {
                    Ok(Request { id, command: Command::Hello { protocol } }) => {
                        let answer = hello(service, protocol);
                        greeted = answer.is_ok();
                        protocol::reply(id, answer)
                    }
                    // At once, so that the last choice is also the one that counts.
                    Ok(Request { id, command: Command::TurnOff { wanted } }) if greeted => {
                        service.monitor.turn_off(wanted);
                        protocol::reply(id, Ok(json!({})))
                    }
                    Ok(Request { id, command }) if greeted => {
                        let is_work = matches!(
                            command,
                            Command::Add { .. }
                                | Command::Get { .. }
                                | Command::Use { .. }
                                | Command::Update { .. }
                        );
                        if is_work {
                            service.monitor.postpone();
                        }
                        // It goes on when the window is closed.
                        let staying =
                            is_work.then(|| (service.monitor.attend(), service.monitor.work()));
                        // Pausing takes a moment and must not hold up anything else.
                        let replies = replies.clone();
                        tokio::spawn(async move {
                            let quits = matches!(command, Command::Quit);
                            let result = execute(service, command).await;
                            drop(staying);
                            service.monitor.look_now();
                            let reply = (protocol::reply(id, result), quits);
                            if replies.send(reply).is_err() && quits {
                                service.monitor.quit();
                            }
                        });
                        continue;
                    }
                    Ok(Request { id, .. }) => {
                        protocol::reply(id, Err(invalid("hello is missing")))
                    }
                    Err(error) => {
                        let id = serde_json::from_str::<Value>(&line)
                            .ok()
                            .and_then(|value| value["id"].as_u64())
                            .unwrap_or_default();
                        // Without the text of the error, which can quote the link.
                        let detail = format!("unknown request, column {}", error.column());
                        protocol::reply(id, Err(invalid(&detail)))
                    }
                }
            }
            Some((reply, quits)) = replied.recv() => {
                last = quits;
                reply
            }
            Ok(()) = updates.changed(), if greeted => {
                let snapshot = updates.borrow_and_update().clone();
                match snapshot.and_then(|snapshot| news(&mut known, &snapshot)) {
                    Some(news) => news,
                    None => continue,
                }
            }
        };
        let mut line = message.to_string();
        line.push('\n');
        let written = writer.write_all(line.as_bytes()).await;
        if last {
            // Only now, so that the interface learns that everything has stopped.
            service.monitor.quit();
        }
        written?;
    }
}

type Known = (HashMap<DownloadId, Value>, Ending);

/// What this client does not know yet. The first message is sent even if it is empty.
fn news(known: &mut Option<Known>, snapshot: &Snapshot) -> Option<Value> {
    let first = known.is_none();
    let (before, ending) = known.take().unwrap_or_default();
    let downloads = &snapshot.downloads;
    let changed: Vec<_> = downloads
        .iter()
        .filter(|(id, value)| before.get(id) != Some(value))
        .map(|(_, value)| value)
        .collect();
    let gone = |id: &&DownloadId| !downloads.iter().any(|(other, _)| other == *id);
    let removed: Vec<_> = before.keys().filter(gone).copied().collect();
    *known = Some((downloads.iter().cloned().collect(), snapshot.ending));
    if snapshot.leaves {
        return Some(json!({ "leaves": true }));
    }
    if changed.is_empty() && removed.is_empty() && ending == snapshot.ending && !first {
        return None;
    }
    let seconds = match snapshot.ending {
        Ending::Soon(at) => Some(at.saturating_duration_since(Instant::now()).as_secs()),
        _ => None,
    };
    Some(json!({
        "changed": changed,
        "removed": removed,
        "turnsOff": snapshot.ending != Ending::StayOn,
        "secondsLeft": seconds,
    }))
}

fn hello(service: &Service, protocol: u32) -> Result<Value, Failure> {
    if protocol != protocol::VERSION {
        let detail = format!("the service speaks version {}", protocol::VERSION);
        return Err(Failure { kind: "version", detail });
    }
    service.engine.as_ref().map_err(|error| error.clone())?;
    Ok(json!({ "protocol": protocol::VERSION, "version": env!("CARGO_PKG_VERSION") }))
}

async fn execute(service: &Service, command: Command) -> Result<Value, Failure> {
    let engine = service.engine.as_ref().map_err(|error| error.clone())?;
    match command {
        Command::Hello { .. } => {}
        Command::Add { url, folder, again } => {
            return add(engine, &service.library, &url, &folder, again).await;
        }
        Command::Look { url, folder } => {
            return repository::look(
                engine,
                &service.library,
                (&service.apps, &service.accounts),
                &url,
                &absolute(&folder)?,
            )
            .await;
        }
        Command::Get { link, commit, folder, name, paths, reuse } => {
            return repository::get(
                engine,
                &service.adding,
                (&service.library, reuse.then_some(&service.apps)),
                (&link, commit.as_deref()),
                &absolute(&folder)?,
                &name,
                &paths,
            )
            .await;
        }
        Command::Search(wish) => return repository::search(&wish).await,
        Command::Catalog => {
            let (date, mut entries) = service.catalog.get().await.unwrap_or_default();
            entries.iter_mut().for_each(sizes::measure);
            return Ok(json!({ "date": date, "entries": entries, "machine": Machine::this() }));
        }
        Command::Sizes { repos } if repos.len() <= 100 => {
            return Ok(service.sizes.get(repos).await);
        }
        Command::Sizes { .. } => return Err(invalid("too many at once")),
        Command::Cards => return aside(|| Ok(crate::cards::describe())).await,
        Command::Library => {
            let (list, library) = (engine.list()?, service.library.clone());
            return aside(move || Ok(library.describe(&list))).await;
        }
        Command::LibraryFiles { model } => {
            let (list, library) = (engine.list()?, service.library.clone());
            return aside(move || library.files(model, &list)).await;
        }
        Command::Check { model } => service.library.check(model)?,
        Command::StopCheck { model } => service.library.stop(model),
        Command::Repair { model } => {
            return repository::repair(engine, &service.adding, &service.library, model).await;
        }
        Command::Use { model, app, kinds, copy } => {
            let (list, library) = (engine.list()?, service.library.clone());
            let chosen = library.chosen(model, &list)?;
            return service.apps.hand_over(app, &chosen, &kinds, copy).await;
        }
        Command::Progress => return Ok(service.apps.progress()),
        Command::StopWork => service.apps.stop(),
        Command::Account => return Ok(service.accounts.describe()),
        Command::SignIn { key } => return service.accounts.sign_in(engine, key).await,
        Command::BrowserSignIn => {
            let page = service.accounts.begin(service.folder.clone()).await?;
            return Ok(json!({ "page": page }));
        }
        Command::BrowserSignedIn => return service.accounts.signed_in().await,
        Command::CancelSignIn => service.accounts.cancel(),
        Command::Versions { link } => return repository::versions(&link).await,
        Command::Scan { folder } => {
            let (library, sizes) = (service.library.clone(), service.sizes.clone());
            service.scans.start(absolute(&folder)?, library, sizes)?;
        }
        Command::ScanState => return Ok(service.scans.describe()),
        Command::StopScan => service.scans.stop(),
        Command::Take { scan, matches } => {
            let (scans, library) = (service.scans.clone(), service.library.clone());
            return aside(move || scans.take(&library, scan, &matches)).await;
        }
        Command::SignOut => service.accounts.sign_out(engine).await?,
        Command::Places => return Ok(service.apps.places()),
        Command::SetPlaces { places } => service.apps.set_places(places)?,
        Command::Newer { model } => return repository::newer(&service.library, model).await,
        Command::Update { model } => {
            return repository::update(engine, &service.adding, &service.library, model).await;
        }
        Command::Paths { model, aside: only } => {
            let (list, library) = (engine.list()?, service.library.clone());
            return aside(move || library.paths(model, &list, only)).await;
        }
        Command::Usage { model, download } => {
            let list = engine.list()?;
            let info = list.iter().find(|info| Some(info.id) == download);
            let id = model.or_else(|| service.library.brought_by(info?));
            if let Some(id) = id {
                let look = async |link: &str| -> Result<_, Failure> {
                    Ok(dm_huggingface::open(repository::sites(), link).await?)
                };
                return service.library.usage(id, look).await;
            }
            // A single file that came with a link. Its model page knows more.
            let origin =
                info.and_then(|info| dm_huggingface::origin_at(repository::sites(), &info.url));
            let origin = origin.ok_or_else(|| invalid("there is no such model"))?;
            return Ok(json!({ "model": null, "repo": origin.repo, "link": origin.link }));
        }
        Command::Kinds { model } => return repository::kinds(&service.library, model).await,
        Command::Forget { model } => service.library.forget(model)?,
        Command::Files { download } => {
            let list = engine.list()?;
            return aside(move || Ok(find(&list, download)?.files())).await;
        }
        Command::Gone => {
            let list = engine.list()?;
            return aside(move || Ok(gone(&list))).await;
        }
        Command::Pause { download } => {
            let list = engine.list()?;
            find(&list, download)?.pause(engine).await?;
        }
        Command::Rules => return Ok(json!(*service.decisions.lock().await)),
        Command::SetRules { rules } => {
            if !rules.is_valid() {
                return Err(invalid("impossible rules"));
            }
            let mut decisions = service.decisions.lock().await;
            // First, or the window and the engine would disagree if this fails.
            rules.save(&service.folder)?;
            engine.set_rules(rules.rules());
            service.monitor.set_notify(rules.notify);
            *decisions = rules;
        }
        Command::TurnOff { wanted } => {
            service.monitor.turn_off(wanted);
        }
        Command::Elsewhere { download } => {
            return repository::elsewhere(&find(&engine.list()?, download)?).await;
        }
        Command::Switch { download, site } => {
            let list = engine.list()?;
            return repository::switch(engine, &find(&list, download)?, &site).await;
        }
        Command::Hurry { download } => find(&engine.list()?, download)?.hurry(engine)?,
        Command::Resume { download } => find(&engine.list()?, download)?.resume(engine)?,
        Command::Restart { download } => find(&engine.list()?, download)?.restart(engine)?,
        Command::Refresh { download, url } => {
            engine.refresh_url(download, &direct(&url)?)?;
            engine.enqueue(download)?;
        }
        Command::Remove { download } => {
            let list = engine.list()?;
            // Afterwards nobody would know that it has arrived.
            service.library.sync(repository::sites(), &list);
            find(&list, download)?.remove(engine).await?;
        }
        Command::Quit => engine.shutdown().await,
    }
    Ok(json!({}))
}

/// For what looks at many files, on a disk that may have to wake up first.
async fn aside(
    work: impl FnOnce() -> Result<Value, Failure> + Send + 'static,
) -> Result<Value, Failure> {
    let failed =
        |error: tokio::task::JoinError| Failure { kind: "internal", detail: error.to_string() };
    tokio::task::spawn_blocking(work).await.map_err(failed)?
}

/// Entries without missing files are left out.
fn gone(list: &[DownloadInfo]) -> Value {
    let entries = entries(list).into_iter().map(|entry| (entry.id, entry.gone()));
    let gone = entries.filter(|(_, files)| *files > 0);
    gone.map(|(id, files)| json!({ "download": id, "files": files })).collect()
}

fn find(list: &[DownloadInfo], id: DownloadId) -> Result<Entry<'_>, Failure> {
    let entry = entries(list).into_iter().find(|entry| entry.id == id);
    entry.ok_or_else(|| invalid("there is no such download"))
}

fn absolute(folder: &str) -> Result<PathBuf, Failure> {
    Some(PathBuf::from(folder))
        .filter(|folder| folder.is_absolute())
        .ok_or_else(|| invalid("the folder is not absolute"))
}

async fn add(
    engine: &Engine,
    library: &Library,
    link: &str,
    folder: &str,
    again: bool,
) -> Result<Value, Failure> {
    let url = direct(link)?;
    // The site knows what the file must contain. Without that it is an ordinary download.
    let ask = repository::file(link);
    let known = tokio::time::timeout(Duration::from_secs(8), ask).await.ok().flatten();
    let (repo, file) = known.unzip();
    let sha256 = file.as_ref().and_then(RepoFile::sha256).map(str::to_owned);
    let url = file.as_ref().map_or(url, |file| file.url.clone());
    if !again && let Some(other) = engine.duplicates(&url, sha256.as_deref())?.first() {
        let id = other.set.as_ref().map_or(other.id, |set| set.id);
        return Ok(json!({ "duplicate": id }));
    }
    let folder = absolute(folder)?;
    std::fs::create_dir_all(&folder).map_err(dm_engine::EngineError::from)?;
    let id = engine.add(NewDownload {
        url,
        directory: folder,
        file_name: file.as_ref().map(|file| file.name.clone()),
        sha256,
        git_blob: file.as_ref().and_then(RepoFile::git_blob).map(str::to_owned),
        expected: file.as_ref().map(|file| file.size),
    })?;
    if let Some(link) = repo {
        library.expect(id, link);
    }
    engine.enqueue(id)?;
    Ok(json!({ "download": id }))
}

/// The address of the file itself, also when the link leads to a page about the file.
fn direct(url: &str) -> Result<String, Failure> {
    match dm_huggingface::target(url) {
        Target::File(url) => Ok(url),
        Target::Elsewhere => Ok(url.trim().to_owned()),
        Target::Repository => {
            Err(Failure { kind: "repository", detail: "the link leads to a repository".into() })
        }
    }
}

fn invalid(detail: &str) -> Failure {
    Failure { kind: "invalid-input", detail: detail.into() }
}
