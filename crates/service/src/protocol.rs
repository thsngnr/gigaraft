// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Messages between the service and the user interface: one JSON object per line.
//!
//! The interface sends numbered requests and gets one reply for each. After `hello` the
//! service also sends updates by itself; the first one contains every download.

use std::collections::HashMap;

use dm_engine::{DownloadId, EngineError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::account::Key;
use crate::apps::{App, Places};
use crate::library::ModelId;
use crate::rules::Decisions;

/// Must be equal on both sides. Changes whenever a message changes its meaning.
pub const VERSION: u32 = 15;

#[derive(Debug, Deserialize)]
pub struct Request {
    pub id: u64,
    #[serde(flatten)]
    pub command: Command,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum Command {
    Hello {
        protocol: u32,
    },
    Add {
        url: String,
        folder: String,
        /// Download even if the same file is already in the list.
        #[serde(default)]
        again: bool,
    },
    /// Describes the files of one entry.
    Files {
        download: DownloadId,
    },
    /// Finished entries whose files are no longer where they were.
    Gone,
    Pause {
        download: DownloadId,
    },
    Resume {
        download: DownloadId,
    },
    /// Starts without waiting for its turn or for the hours.
    Hurry {
        download: DownloadId,
    },
    /// Asks another site for the same content. Nothing changes yet.
    Elsewhere {
        download: DownloadId,
    },
    /// Continues from the other site, if it is still the one that the user agreed to.
    Switch {
        download: DownloadId,
        site: String,
    },
    /// What the user has decided about the queue.
    Rules,
    SetRules {
        rules: Decisions,
    },
    /// Turns the computer off after the last download, this time only.
    TurnOff {
        wanted: bool,
    },
    /// Discards what has arrived and begins again.
    Restart {
        download: DownloadId,
    },
    /// Continues with a fresh link to the same file.
    Refresh {
        download: DownloadId,
        url: String,
    },
    /// Removes the entry and its partial file. A finished file stays.
    Remove {
        download: DownloadId,
    },
    /// Shows what a repository offers.
    Look {
        url: String,
        folder: String,
    },
    /// Downloads files of a repository, as one entry.
    Get {
        link: String,
        /// The version that was looked at.
        commit: Option<String>,
        folder: String,
        name: String,
        paths: Vec<String>,
        /// Use files that other programs already have.
        #[serde(default)]
        reuse: bool,
    },
    Search(dm_huggingface::Wish),
    /// The list of new models.
    Catalog,
    /// How large these are, and whether they fit.
    Sizes {
        repos: Vec<String>,
    },
    /// The graphics cards and what they are doing.
    Cards,
    /// The models on this computer.
    Library,
    LibraryFiles {
        model: ModelId,
    },
    /// Compares everything with the checksums.
    Check {
        model: ModelId,
    },
    StopCheck {
        model: ModelId,
    },
    /// Downloads what is missing or damaged.
    Repair {
        model: ModelId,
    },
    /// Gives a model to another program.
    Use {
        model: ModelId,
        app: App,
        /// Which part of a model a file is, if its folder does not say it.
        #[serde(default)]
        kinds: HashMap<String, String>,
        /// On another disk it takes up space a second time.
        #[serde(default)]
        copy: bool,
    },
    /// How far the copying or comparing of `use` and `get` is.
    Progress,
    StopWork,
    /// Who the user is on Hugging Face.
    Account,
    SignIn {
        key: Key,
    },
    /// Begins a login in the browser and returns the page to open.
    BrowserSignIn,
    /// Waits until the user has agreed there, or has not.
    BrowserSignedIn,
    CancelSignIn,
    SignOut,
    /// The branches and tags of a repository.
    Versions {
        link: String,
    },
    /// Looks for models that are on this computer already.
    Scan {
        folder: String,
    },
    /// How far it is, and what it has found.
    ScanState,
    StopScan,
    /// Puts some of what was found into the library.
    Take {
        /// Which search this is about.
        scan: u64,
        /// By the position among the matches.
        matches: Vec<usize>,
    },
    /// Where other programs have their models.
    Places,
    SetPlaces {
        places: Places,
    },
    /// Asks the site whether the publisher has replaced files.
    Newer {
        model: ModelId,
    },
    /// Downloads what the publisher has replaced. The old files are kept.
    Update {
        model: ModelId,
    },
    /// The files of a model, for deleting them.
    Paths {
        model: ModelId,
        /// Only old and damaged ones that were kept.
        #[serde(default)]
        aside: bool,
    },
    /// Takes the model off the list. The files stay.
    Forget {
        model: ModelId,
    },
    /// Which programs open a model, by its place in the library or by the download.
    Usage {
        model: Option<ModelId>,
        download: Option<DownloadId>,
    },
    /// Which ComfyUI folder each file belongs to, as far as the page of the model says it.
    Kinds {
        model: ModelId,
    },
    /// Stops everything now. The next start continues it.
    Quit,
}

/// Why a request failed. `kind` is for the interface, `detail` for diagnostics.
#[derive(Debug, Serialize)]
pub struct Failure {
    pub kind: &'static str,
    pub detail: String,
}

impl From<EngineError> for Failure {
    fn from(error: EngineError) -> Self {
        Self { kind: error.kind.as_str(), detail: error.detail }
    }
}

pub fn reply(id: u64, result: Result<Value, Failure>) -> Value {
    match result {
        Ok(result) => json!({ "id": id, "result": result }),
        Err(error) => json!({ "id": id, "error": error }),
    }
}
