// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Finds out where a file is from when only its name is known, and which versions there are.
//!
//! An equal name is only a hint. Whoever uses it has to compare the size and the checksum.

use reqwest::Url;
use serde::{Deserialize, Serialize};

use crate::{Link, RepoError, fetch};

/// A repository with the files it has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// `owner/name`
    pub repo: String,
    pub paths: Vec<String>,
}

#[derive(Deserialize)]
struct Entry {
    id: String,
    #[serde(default)]
    siblings: Vec<Name>,
}

#[derive(Deserialize)]
struct Name {
    rfilename: String,
}

/// The most downloaded repositories with this text in their name.
pub async fn named(endpoint: &str, text: &str) -> Result<Vec<Hit>, RepoError> {
    ask(endpoint, &[("search", text), ("sort", "downloads"), ("limit", "50")]).await
}

/// Everything that one owner has published.
pub async fn of_owner(endpoint: &str, owner: &str) -> Result<Vec<Hit>, RepoError> {
    ask(endpoint, &[("author", owner), ("limit", "1000")]).await
}

async fn ask(endpoint: &str, question: &[(&str, &str)]) -> Result<Vec<Hit>, RepoError> {
    let url = Url::parse(endpoint).and_then(|url| url.join("/api/models"));
    let mut url = url.map_err(|_| RepoError::InvalidLink)?;
    url.query_pairs_mut().extend_pairs(question).append_pair("expand", "siblings");
    let found: Vec<Entry> = fetch(url).await?;
    let hit = |entry: Entry| Hit {
        repo: entry.id,
        paths: entry.siblings.into_iter().map(|name| name.rfilename).collect(),
    };
    Ok(found.into_iter().map(hit).collect())
}

/// The names that can stand for a version of a repository.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Versions {
    pub branches: Vec<Version>,
    pub tags: Vec<Version>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    pub name: String,
    /// What opens it.
    #[serde(default, skip_deserializing)]
    pub link: String,
}

/// Only for Hugging Face.
pub async fn versions(endpoint: &str, link: &str) -> Result<Versions, RepoError> {
    let link = Link::parse(link).ok_or(RepoError::InvalidLink)?;
    let kind = if link.dataset { "datasets" } else { "models" };
    let mut found: Versions = fetch(link.url(endpoint, &["api", kind], ["refs"])?).await?;
    for version in found.branches.iter_mut().chain(&mut found.tags) {
        let other = Link { revision: version.name.clone(), inside: String::new(), ..link.clone() };
        version.link = other.canonical();
    }
    Ok(found)
}
