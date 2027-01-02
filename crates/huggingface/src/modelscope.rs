// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Lists and searches repositories on ModelScope. Its files have a SHA-256 each, also the small
//! ones, and the address of a file can name a version, so everything works as it does elsewhere.

use std::collections::HashSet;

use percent_encoding::percent_decode_str;
use reqwest::Url;
use serde::Deserialize;
use tokio::task::JoinSet;

use crate::search::{Found, Order, Results, Wish, arrange};
use crate::{Checksum, Origin, Repo, RepoError, RepoFile, Target, fetch, is_commit, repo_file};

/// How links to it begin in the library and between the service and the window.
const PREFIX: &str = "modelscope.cn/";
pub(crate) const NEWEST: &str = "master";
/// The site allows no more.
const PAGE: usize = 50;
/// Asked for at the same time. It refuses to go very deep.
const PAGES: usize = 4;

/// What we call a task, and what this site calls it. The others have the same name everywhere.
const TASKS: [(&str, &str); 3] = [
    ("text-to-image", "text-to-image-synthesis"),
    ("automatic-speech-recognition", "auto-speech-recognition"),
    ("text-to-video", "text-to-video-synthesis"),
];

/// A link that leads to this site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    repo: String,
    revision: String,
    /// A file, or empty.
    inside: String,
}

impl Place {
    /// Understands the links from the address bar and our own short ones.
    pub fn parse(link: &str) -> Option<Self> {
        let link = link.trim().split(['?', '#']).next()?;
        let link = link.split_once("://").map_or(link, |(_, rest)| rest);
        let path = link.strip_prefix("www.").unwrap_or(link).strip_prefix(PREFIX)?;
        let mut parts = path
            .split('/')
            .filter(|part| !part.is_empty())
            .map(|part| percent_decode_str(part).decode_utf8_lossy().into_owned())
            .peekable();
        parts.next_if(|part| part == "models");
        let (owner, name) = (parts.next()?, parts.next()?);
        let is_valid = |part: &str| {
            part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                && !part.starts_with('.')
        };
        if !is_valid(&owner) || !is_valid(&name) || owner == "datasets" {
            return None;
        }
        let mut place = Self {
            repo: format!("{owner}/{name}"),
            revision: NEWEST.into(),
            inside: String::new(),
        };
        let rest: Vec<String> = parts.collect();
        match rest.iter().map(String::as_str).collect::<Vec<_>>()[..] {
            ["file", "view", revision, ref inside @ ..]
            | ["resolve", revision, ref inside @ ..] => {
                place.revision = revision.into();
                place.inside = inside.join("/");
            }
            ["tree", revision] => place.revision = revision.into(),
            _ => {}
        }
        Some(place)
    }

    fn link(&self) -> String {
        format!("{PREFIX}{}/tree/{}", self.repo, self.revision)
    }

    pub fn revision(&self) -> &str {
        &self.revision
    }

    /// The link to the repository, and the file in it.
    pub fn parts(self) -> (String, String) {
        (self.link(), self.inside)
    }

    pub fn target(&self) -> Target {
        if self.inside.is_empty() {
            return Target::Repository;
        }
        let file = address(crate::MODELSCOPE, &self.repo, &self.revision, &self.inside);
        file.map_or(Target::Repository, Target::File)
    }
}

/// Where the file with this address is from.
pub(crate) fn origin(endpoint: &str, url: &str) -> Option<Origin> {
    let (site, url) = (Url::parse(endpoint).ok()?, Url::parse(url).ok()?);
    let path = url.path().trim_start_matches('/');
    if site.origin() != url.origin() || !path.contains("/resolve/") {
        return None;
    }
    let mut place = Place::parse(&format!("{PREFIX}{path}"))?;
    let commit = is_commit(&place.revision).then(|| place.revision.clone());
    if commit.is_some() {
        place.revision = NEWEST.into();
    }
    let repo = place.repo.clone();
    let (link, path) = place.parts();
    (!path.is_empty()).then_some(Origin { repo, link, path, commit })
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Listing {
    data: Files,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Files {
    #[serde(default)]
    files: Vec<File>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct File {
    path: String,
    /// Folders have none.
    #[serde(default)]
    sha256: String,
    #[serde(default)]
    size: u64,
    /// The version that changed this file last.
    #[serde(default)]
    revision: String,
    #[serde(default)]
    committed_date: u64,
}

#[derive(Deserialize)]
struct Answer<T> {
    data: T,
}

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    models: Vec<Model>,
    #[serde(default)]
    total_count: usize,
}

#[derive(Deserialize)]
struct Model {
    id: String,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    likes: u64,
    license: Option<String>,
    #[serde(default)]
    tasks: Vec<String>,
    created_at: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    gated: bool,
    #[serde(default)]
    private: bool,
}

impl Model {
    fn task(&self) -> Option<String> {
        let task = self.tasks.first()?;
        let ours = TASKS.iter().find(|(_, theirs)| theirs == task).map(|(ours, _)| *ours);
        Some(ours.unwrap_or(task).to_owned())
    }

    fn needs_login(&self) -> bool {
        self.gated || self.private
    }
}

fn url(endpoint: &str, parts: &[&str]) -> Result<Url, RepoError> {
    let mut url = Url::parse(endpoint).map_err(|_| RepoError::InvalidLink)?;
    url.path_segments_mut()
        .map_err(|()| RepoError::InvalidLink)?
        .pop_if_empty()
        .extend(parts.iter().flat_map(|part| part.split('/')));
    Ok(url)
}

fn address(endpoint: &str, repo: &str, revision: &str, path: &str) -> Result<String, RepoError> {
    Ok(url(endpoint, &["models", repo, "resolve", revision, path])?.into())
}

pub(crate) async fn list(endpoint: &str, place: &Place) -> Result<Repo, RepoError> {
    let about = url(endpoint, &["openapi", "v1", "models", &place.repo])?;
    let (files, about) =
        tokio::join!(files(endpoint, &place.repo, &place.revision), fetch::<Answer<Model>>(about));
    let (commit, files) = files?;
    let about = match about {
        Ok(answer) => Some(answer.data),
        Err(RepoError::TooManyRequests) => return Err(RepoError::TooManyRequests),
        // Without this answer only the license and the purpose are missing.
        Err(_) => None,
    };
    Ok(Repo {
        name: place.repo.clone(),
        link: place.link(),
        commit,
        needs_login: about.as_ref().is_some_and(Model::needs_login),
        by_hand: false,
        license: about.as_ref().and_then(|about| about.license.clone()),
        tags: vec![],
        task: about.as_ref().and_then(Model::task),
        files,
    })
}

/// The newest version and its files.
pub(crate) async fn files(
    endpoint: &str,
    repo: &str,
    revision: &str,
) -> Result<(String, Vec<RepoFile>), RepoError> {
    let mut list = url(endpoint, &["api", "v1", "models", repo, "repo", "files"])?;
    list.query_pairs_mut().append_pair("Recursive", "true");
    if revision != NEWEST {
        list.query_pairs_mut().append_pair("Revision", revision);
    }
    let found = fetch::<Listing>(list).await?.data.files;
    // The site does not say which version the list is, but no file can be newer than it.
    let newest = found
        .iter()
        .filter(|file| !file.revision.is_empty() && !crate::is_commit(revision))
        .max_by_key(|file| file.committed_date);
    let commit = newest.map_or_else(|| revision.to_owned(), |file| file.revision.clone());
    let mut taken = HashSet::new();
    let files = found
        .into_iter()
        .filter(|file| file.sha256.len() == 64)
        .map(|file| {
            let version = if file.revision.is_empty() { &commit } else { &file.revision };
            let url = address(endpoint, repo, version, &file.path)?;
            repo_file(file.path, file.size, Checksum::Sha256(file.sha256), url, &mut taken)
        })
        .collect::<Result<_, _>>()?;
    Ok((commit, files))
}

fn theirs(task: &str) -> &str {
    TASKS.iter().find(|(ours, _)| *ours == task).map_or(task, |(_, theirs)| theirs)
}

pub(crate) async fn search(endpoint: &str, wish: &Wish) -> Result<Results, RepoError> {
    let tasks: Vec<Option<&str>> = match &wish.tasks[..] {
        [] => vec![None],
        tasks => tasks.iter().map(|task| Some(theirs(task))).collect(),
    };
    // It cannot sort by the day of publication. What it puts first by itself is mostly new.
    let sorts: &[&str] = match wish.order {
        Order::Downloads => &["downloads"],
        Order::Likes => &["likes"],
        Order::Newest => &["default", "last_modified"],
    };
    let pages = (PAGES / tasks.len().max(1)).max(1);
    let mut questions = JoinSet::new();
    for (sort, task) in sorts.iter().flat_map(|sort| tasks.iter().map(move |task| (sort, task))) {
        for page in 1..=pages {
            let mut url = url(endpoint, &["openapi", "v1", "models"])?;
            {
                let mut query = url.query_pairs_mut();
                let text = wish.text.trim();
                if !text.is_empty() {
                    query.append_pair("search", text);
                }
                if wish.only_gguf {
                    query.append_pair("filter.library", "gguf");
                }
                if let Some(task) = task {
                    query.append_pair("filter.task", task);
                }
                query.append_pair("sort", sort);
                query.append_pair("page_size", &PAGE.to_string());
                query.append_pair("page_number", &page.to_string());
            }
            questions.spawn(fetch::<Answer<Page>>(url));
        }
    }
    let (mut found, mut more) = (Vec::new(), false);
    while let Some(answer) = questions.join_next().await {
        let page = answer.map_err(|error| RepoError::Unexpected(error.to_string()))??.data;
        more |= page.total_count > pages * PAGE;
        found.extend(page.models.into_iter().map(Found::from));
    }
    Ok(arrange(found, more, usize::MAX, wish))
}

impl From<Model> for Found {
    fn from(model: Model) -> Self {
        let has = |wanted: &str| model.tags.iter().any(|tag| tag.eq_ignore_ascii_case(wanted));
        Self {
            gguf: has("library:gguf") || has("custom_tag:gguf"),
            task: model.task(),
            needs_login: model.needs_login(),
            link: Some(format!("{PREFIX}{}", model.id)),
            downloads: model.downloads,
            likes: model.likes,
            created: model.created_at,
            repo: model.id,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn understands_links() {
        let place =
            |link: &str| Place::parse(link).map(|place| (place.repo, place.revision, place.inside));
        let newest = Some(("Qwen/Q-0.6B".into(), "master".into(), String::new()));
        for link in [
            "https://modelscope.cn/models/Qwen/Q-0.6B",
            "https://www.modelscope.cn/models/Qwen/Q-0.6B/files",
            "modelscope.cn/Qwen/Q-0.6B",
            "modelscope.cn/Qwen/Q-0.6B/tree/master",
        ] {
            assert_eq!(place(link), newest, "{link}");
        }
        let file = "https://modelscope.cn/models/a/b/file/view/v1/x%20y/m.gguf?status=2";
        assert_eq!(place(file), Some(("a/b".into(), "v1".into(), "x y/m.gguf".into())));
        let direct = "https://modelscope.cn/models/a/b/resolve/v1/x%20y/m.gguf";
        assert_eq!(Place::parse(file).unwrap().target(), Target::File(direct.into()));
        for other in
            ["https://huggingface.co/a/b", "modelscope.cn", "modelscope.cn/models/a", "a/b"]
        {
            assert_eq!(place(other), None, "{other}");
        }
    }

    #[test]
    fn says_tasks_as_everywhere_else() {
        let model = r#"{"id":"a/b","tasks":["auto-speech-recognition"],"tags":["library:gguf"]}"#;
        let found = Found::from(serde_json::from_str::<Model>(model).unwrap());
        assert_eq!(found.task.as_deref(), Some("automatic-speech-recognition"));
        assert_eq!((found.gguf, found.link.as_deref()), (true, Some("modelscope.cn/a/b")));
    }
}
