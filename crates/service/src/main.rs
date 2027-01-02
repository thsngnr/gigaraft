// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Runs the download engine without a window. The user interface connects through a named
//! pipe and may come and go; this process ends once nobody needs it.
//!
//! Usage: `dm-service --pipe <name> --data <folder>`
#![windows_subsystem = "windows"]

mod account;
mod apps;
mod browser;
mod cards;
mod catalog;
mod connection;
mod ending;
mod entry;
mod front;
mod library;
mod machine;
mod monitor;
mod notices;
mod pipe;
mod placing;
mod protocol;
mod repository;
mod rules;
mod scan;
mod sizes;
mod tray;
mod words;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use dm_engine::{DownloadId, Engine, EngineError, Options, Status};
use tokio::sync::mpsc;
use tray::Order;

/// Everything a connection needs.
struct Service {
    /// The user interface has to explain why the download list cannot be opened.
    engine: Result<Engine, EngineError>,
    monitor: monitor::Monitor,
    catalog: catalog::Catalog,
    library: Arc<library::Library>,
    sizes: Arc<sizes::Sizes>,
    apps: apps::Apps,
    accounts: Arc<account::Accounts>,
    scans: Arc<scan::Scans>,
    folder: PathBuf,
    decisions: tokio::sync::Mutex<rules::Decisions>,
    /// Held while files of a repository are added.
    adding: tokio::sync::Mutex<()>,
}

#[tokio::main]
async fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [pipe, name, data, folder] = arguments.as_slice() else { return ExitCode::from(2) };
    if pipe != "--pipe" || data != "--data" {
        return ExitCode::from(2);
    }
    // Also makes sure that there is only one service: the name can be taken only once.
    let Ok(listener) = pipe::Listener::bind(name) else { return ExitCode::from(3) };

    let folder = PathBuf::from(folder);
    let decisions = rules::Decisions::load(&folder);
    let accounts = Arc::new(account::Accounts::open(&repository::endpoint()));
    // Otherwise downloads would begin with a key that has ended. It is only due after hours.
    let _ = tokio::time::timeout(Duration::from_secs(4), accounts.renew()).await;
    let (engine, kept) = match open(&folder, &decisions, &accounts) {
        Ok((engine, kept)) => (Ok(engine), kept),
        Err(error) => (Err(error), HashMap::new()),
    };
    let catalog = catalog::Catalog::open(&folder);
    let list = engine.as_ref().ok().and_then(|engine| engine.list().ok()).unwrap_or_default();
    let library = library::Library::open(&folder, repository::sites(), &list);
    if let Ok(engine) = &engine {
        repository::pin(engine, &library, &list);
    }
    let service: &'static Service = Box::leak(Box::new(Service {
        engine,
        monitor: monitor::Monitor::new(),
        catalog,
        library,
        sizes: sizes::Sizes::open(&folder),
        apps: apps::Apps::open(&folder),
        accounts,
        scans: Default::default(),
        folder,
        decisions: decisions.into(),
        adding: Default::default(),
    }));
    service.monitor.set_notify(service.decisions.lock().await.notify);
    let (orders, received) = mpsc::unbounded_channel();
    let front = front::Front::start(&service.folder, orders);
    tokio::select! {
        () = service.monitor.run(service.engine.as_ref().ok(), kept, front) => {}
        () = connection::accept(listener, service) => {}
        () = obey(received, service) => {}
        () = remember(service) => {}
        () = service.accounts.stay_signed_in() => {}
    }
    if let Ok(engine) = &service.engine {
        engine.shutdown().await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(5), service.accounts.settle()).await;
    ExitCode::SUCCESS
}

/// Keeps the library up to date, also while there is no window.
async fn remember(service: &'static Service) {
    let Ok(engine) = &service.engine else { return std::future::pending().await };
    let mut updates = service.monitor.subscribe();
    let mut known = Vec::new();
    while updates.changed().await.is_ok() {
        let (finished, failed): (Vec<_>, Vec<_>) = {
            let snapshot = updates.borrow_and_update();
            let downloads = snapshot.iter().flat_map(|snapshot| &snapshot.downloads);
            downloads
                .map(|(id, value)| {
                    ((*id, value["filesDone"].as_u64()), value["error"].as_str().map(str::to_owned))
                })
                .unzip()
        };
        if failed.iter().flatten().any(|error| error == "not-found")
            && let Ok(list) = engine.list()
        {
            repository::unpin(engine, &list);
        }
        if finished != known {
            known = finished;
            if let Ok(list) = engine.list() {
                service.library.sync(repository::sites(), &list);
            }
        }
    }
    std::future::pending().await
}

/// Does what the user has chosen at the icon.
async fn obey(mut orders: mpsc::UnboundedReceiver<Order>, service: &'static Service) {
    while let Some(order) = orders.recv().await {
        let Ok(engine) = &service.engine else { continue };
        let monitor = &service.monitor;
        match order {
            Order::Open => front::open_window(&service.folder),
            Order::Pause => {
                let busy = engine.list().unwrap_or_default().into_iter();
                let busy: Vec<_> = busy.filter(|info| entry::is_busy(info.status)).collect();
                // From the end, or each pause would let the next one in the queue begin.
                for info in busy.iter().rev() {
                    // What has finished in the meantime needs no pause.
                    if engine.pause(info.id).await.is_ok_and(|now| now.status == Status::Paused) {
                        monitor.held().insert(0, info.id);
                    }
                }
            }
            Order::Resume => {
                let held = std::mem::take(&mut *monitor.held());
                for id in held {
                    let _ = engine.enqueue(id);
                }
            }
            Order::TurnOff(wanted) => monitor.turn_off(wanted),
            Order::Quit => {
                // First the window, or it would start the service again.
                monitor.leave();
                engine.shutdown().await;
                tokio::time::sleep(Duration::from_millis(500)).await;
                return;
            }
            Order::Leave => return,
        }
        monitor.look_now();
    }
    std::future::pending().await
}

/// Also says how much of each interrupted download was already there.
fn open(
    folder: &Path,
    decisions: &rules::Decisions,
    accounts: &account::Accounts,
) -> Result<(Engine, HashMap<DownloadId, u64>), EngineError> {
    std::fs::create_dir_all(folder)?;
    let engine = Engine::open(&folder.join("downloads.db"), Options::default())?;
    engine.set_rules(decisions.rules());
    accounts.introduce(&engine);
    let kept = entry::entries(&engine.list()?)
        .iter()
        .filter(|entry| entry::is_busy(entry.status()) && entry.downloaded() > 0)
        .map(|entry| (entry.id, entry.downloaded()))
        .collect();
    engine.resume_interrupted()?;
    Ok((engine, kept))
}
