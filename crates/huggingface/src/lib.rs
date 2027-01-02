// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Lists the files of a Hugging Face repository and compares them with a folder.
//!
//! The site publishes the size and a checksum of every file: SHA-256 for large files,
//! the Git blob hash for small ones. So a folder can be checked without any help from the user.

mod choices;
mod elsewhere;
mod modelscope;
mod named;
pub mod oauth;
mod saved;
mod search;
mod usage;

use std::collections::HashSet;
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use percent_encoding::percent_decode_str;
use reqwest::{Client, Method, Response, StatusCode, Url};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha256};

pub use choices::{Choice, Kind, choices, suggested, suggested_vision, typical};
pub use elsewhere::{MODELSCOPE, Site, Sites, Source, elsewhere};
pub use named::{Hit, Version, Versions, named, of_owner, versions};
pub use saved::{Changes, Library, Project};
pub use search::{Found, Least, Order, Results, Wish, search};
pub use usage::{Way, needed, way};

pub const ENDPOINT: &str = "https://huggingface.co";

#[derive(Debug)]
pub enum RepoError {
    InvalidLink,
    /// The site does not say whether a repository is private or does not exist.
    NotFoundOrPrivate,
    /// The site asks to wait a few minutes.
    TooManyRequests,
    Network(String),
    Unexpected(String),
}

impl fmt::Display for RepoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLink => write!(f, "not a link to a Hugging Face repository"),
            Self::NotFoundOrPrivate => write!(f, "the repository does not exist or is private"),
            Self::TooManyRequests => write!(f, "too many requests"),
            Self::Network(detail) => write!(f, "network: {detail}"),
            Self::Unexpected(detail) => write!(f, "unexpected answer: {detail}"),
        }
    }
}

impl std::error::Error for RepoError {}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Link {
    dataset: bool,
    owner: String,
    name: String,
    revision: String,
    /// A file or folder inside the repository; empty for everything.
    inside: String,
}

const MAIN: &str = "main";

/// What a pasted link leads to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// One file, with the address that delivers the file instead of a page about it.
    File(String),
    /// A repository or a folder in it. `list` shows its files.
    Repository,
    /// Not a link to this site.
    Elsewhere,
}

/// Recognizes the links that people copy from the address bar.
pub fn target(text: &str) -> Target {
    let Ok(mut url) = Url::parse(text.trim()) else { return Target::Elsewhere };
    if let Some(place) = modelscope::Place::parse(text) {
        return place.target();
    }
    if Link::parse(text).is_none() {
        return Target::Elsewhere;
    }
    let parts: Vec<String> = url.path().split('/').map(Into::into).collect();
    match parts.iter().position(|part| part == "blob" || part == "resolve") {
        Some(at) if parts.len() > at + 2 && !parts[parts.len() - 1].is_empty() => {
            let mut parts = parts;
            parts[at] = "resolve".into();
            url.set_path(&parts.join("/"));
            Target::File(url.into())
        }
        _ => Target::Repository,
    }
}

/// Where a file comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    /// `owner/name`
    pub repo: String,
    /// Lists the newest version of the repository.
    pub link: String,
    pub path: String,
    /// If the address leads to this version and no other.
    pub commit: Option<String>,
}

/// The same for both sites.
pub fn origin_at(sites: &Sites, url: &str) -> Option<Origin> {
    origin(&sites.huggingface, url).or_else(|| modelscope::origin(&sites.modelscope, url))
}

/// The repository that a link leads to, and the file in it, which is empty if the link leads to
/// the repository itself.
pub fn parts(text: &str) -> Option<(String, String)> {
    if let Some(place) = modelscope::Place::parse(text) {
        return Some(place.parts());
    }
    let mut link = Link::parse(text)?;
    let inside = std::mem::take(&mut link.inside);
    Some((link.canonical(), inside))
}

/// The branch or tag that a link names, if it is not what everybody gets. Nothing for a commit.
pub fn branch(link: &str) -> Option<String> {
    let (revision, usual) = match modelscope::Place::parse(link) {
        Some(place) => (place.revision().to_owned(), modelscope::NEWEST),
        None => (Link::parse(link)?.revision, MAIN),
    };
    (revision != usual && !is_commit(&revision)).then_some(revision)
}

/// A name for the folder of a branch, different for every branch.
pub fn as_folder(branch: &str) -> String {
    let name = dm_engine::safe_file_name(&branch.replace('/', "-"));
    if name == branch {
        return name;
    }
    let hash = Sha256::digest(branch);
    format!("{name}-{:02x}{:02x}{:02x}", hash[0], hash[1], hash[2])
}

/// Understands the address of a file.
pub fn origin(endpoint: &str, url: &str) -> Option<Origin> {
    let (site, url) = (Url::parse(endpoint).ok()?, Url::parse(url).ok()?);
    if site.origin() != url.origin() {
        return None;
    }
    // Only the path matters, so that mirrors work like the site itself.
    let link = Link::parse(url.path())?;
    let is_file = url.path().contains("/resolve/") && !link.inside.is_empty();
    let Link { dataset, owner, name, revision, inside } = link;
    let repo = format!("{owner}/{name}");
    let commit = is_commit(&revision).then(|| revision.clone());
    let revision = if commit.is_some() { MAIN.into() } else { revision };
    let whole = Link { dataset, owner, name, revision, inside: String::new() };
    is_file.then(|| Origin { repo, link: whole.canonical(), path: inside, commit })
}

fn is_commit(revision: &str) -> bool {
    revision.len() == 40 && revision.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The address of the same file in another version, or in the newest one without a `commit`.
pub fn at_version(endpoint: &str, url: &str, commit: Option<&str>) -> Option<String> {
    origin(endpoint, url)?;
    let mut url = Url::parse(url).ok()?;
    let mut parts: Vec<String> = url.path().split('/').map(Into::into).collect();
    let at = parts.iter().position(|part| part == "resolve")?;
    *parts.get_mut(at + 1)? = commit.unwrap_or(MAIN).into();
    url.set_path(&parts.join("/"));
    Some(url.into())
}

impl Link {
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let path = match Url::parse(text) {
            Ok(url) => {
                let host = url.host_str()?.trim_start_matches("www.");
                if !matches!(url.scheme(), "http" | "https")
                    || !matches!(host, "huggingface.co" | "hf.co")
                {
                    return None;
                }
                url.path().to_owned()
            }
            Err(_) => text.to_owned(),
        };
        let mut parts = path
            .split('/')
            .filter(|part| !part.is_empty())
            .map(|part| percent_decode_str(part).decode_utf8_lossy().into_owned())
            .peekable();
        let dataset = parts.next_if(|part| part == "datasets").is_some();
        parts.next_if(|part| part == "models");
        let (owner, name) = (parts.next()?, parts.next()?);
        let valid = |part: &str| {
            part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                && !part.starts_with('.')
        };
        if !valid(&owner) || !valid(&name) || owner == "spaces" {
            return None;
        }
        let mut link = Self { dataset, owner, name, revision: MAIN.into(), inside: String::new() };
        if parts.next_if(|part| matches!(part.as_str(), "tree" | "blob" | "resolve")).is_some() {
            link.revision = parts.next()?;
            link.inside = parts.collect::<Vec<_>>().join("/");
        }
        Some(link)
    }

    /// The same text for every way of writing the same link.
    fn canonical(&self) -> String {
        let kind = if self.dataset { "datasets/" } else { "" };
        // A branch can have a slash in its name.
        let revision = self.revision.replace('%', "%25").replace('/', "%2F");
        let mut text = format!("{kind}{}/{}/tree/{revision}", self.owner, self.name);
        if !self.inside.is_empty() {
            text = format!("{text}/{}", self.inside);
        }
        text
    }

    fn url<'a>(
        &'a self,
        endpoint: &str,
        prefix: &[&'a str],
        rest: impl IntoIterator<Item = &'a str>,
    ) -> Result<Url, RepoError> {
        let mut url = Url::parse(endpoint).map_err(|_| RepoError::InvalidLink)?;
        url.path_segments_mut()
            .map_err(|()| RepoError::InvalidLink)?
            .pop_if_empty()
            .extend(prefix)
            .extend([self.owner.as_str(), &self.name])
            .extend(rest);
        Ok(url)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Checksum {
    Sha256(String),
    /// SHA-1 over a short header and the content, as Git computes it.
    GitBlob(String),
}

#[derive(Clone, Debug)]
pub struct RepoFile {
    /// As the site shows it, with `/` between folders.
    pub path: String,
    pub size: u64,
    pub checksum: Checksum,
    pub url: String,
    /// Relative folder and file name that are safe to create on Windows.
    pub folder: PathBuf,
    pub name: String,
}

impl RepoFile {
    pub fn location(&self, root: &Path) -> PathBuf {
        root.join(&self.folder).join(&self.name)
    }

    pub fn sha256(&self) -> Option<&str> {
        match &self.checksum {
            Checksum::Sha256(hash) => Some(hash),
            Checksum::GitBlob(_) => None,
        }
    }

    pub fn git_blob(&self) -> Option<&str> {
        match &self.checksum {
            Checksum::GitBlob(hash) => Some(hash),
            Checksum::Sha256(_) => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Repo {
    pub name: String,
    /// Can be passed to `list` again.
    pub link: String,
    pub commit: String,
    /// The files can be listed but only downloaded after logging in.
    pub needs_login: bool,
    /// The owner looks at every request for access, which can take days.
    pub by_hand: bool,
    /// As the owner states it, for example `apache-2.0`.
    pub license: Option<String>,
    /// What the site says it is for, for example `text-generation`.
    pub task: Option<String>,
    pub tags: Vec<String>,
    pub files: Vec<RepoFile>,
}

impl Repo {
    pub fn is_chat(&self) -> bool {
        self.task.as_deref().is_some_and(is_chat)
    }

    /// Keeps the files that match `filter`: the pieces between the stars must appear in this
    /// order. Upper and lower case are equal. An empty filter keeps everything.
    pub fn select(&mut self, filter: &str) {
        self.files.retain(|file| matches(&file.path, filter));
    }
}

/// Whether a model for this task writes text, possibly about pictures.
pub fn is_chat(task: &str) -> bool {
    ["text-generation", "image-text-to-text", "any-to-any", "image-to-text"].contains(&task)
}

fn matches(path: &str, filter: &str) -> bool {
    let path = path.to_lowercase();
    let mut rest = path.as_str();
    filter.to_lowercase().split('*').all(|piece| match rest.find(piece) {
        Some(at) => {
            rest = &rest[at + piece.len()..];
            true
        }
        None => false,
    })
}

#[derive(Deserialize)]
struct Answer {
    sha: String,
    #[serde(default)]
    pipeline_tag: Option<String>,
    /// `false`, `"auto"` or `"manual"`.
    #[serde(default)]
    gated: serde_json::Value,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    siblings: Vec<Sibling>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sibling {
    rfilename: String,
    blob_id: String,
    size: u64,
    lfs: Option<Lfs>,
}

#[derive(Deserialize)]
struct Lfs {
    sha256: String,
}

/// Reads the file list, whichever of the sites the link leads to.
pub async fn open(sites: &Sites, link: &str) -> Result<Repo, RepoError> {
    match modelscope::Place::parse(link) {
        Some(place) => modelscope::list(&sites.modelscope, &place).await,
        None => list(&sites.huggingface, link).await,
    }
}

/// Searches the site that is named in the wish.
pub async fn find(sites: &Sites, wish: &Wish) -> Result<Results, RepoError> {
    match wish.site {
        Site::HuggingFace => search(&sites.huggingface, wish).await,
        Site::ModelScope => modelscope::search(&sites.modelscope, wish).await,
    }
}

/// Reads the file list. `link` is an address copied from the browser or just `owner/name`.
pub async fn list(endpoint: &str, link: &str) -> Result<Repo, RepoError> {
    let link = Link::parse(link).ok_or(RepoError::InvalidLink)?;
    let kind = if link.dataset { "datasets" } else { "models" };
    let mut url = link.url(endpoint, &["api", kind], ["revision", &link.revision])?;
    url.set_query(Some("blobs=true"));
    build(endpoint, &link, fetch(url).await?)
}

/// The description of a repository, empty if it has none.
pub async fn page(repo: &Repo) -> Result<String, RepoError> {
    const LARGEST: u64 = 2_000_000;
    let file = repo.files.iter().find(|file| file.path.eq_ignore_ascii_case("README.md"));
    let Some(file) = file.filter(|file| file.size <= LARGEST) else { return Ok(String::new()) };
    let url = Url::parse(&file.url).map_err(|_| RepoError::InvalidLink)?;
    Ok(String::from_utf8_lossy(&body(url, 10, LARGEST).await?).into_owned())
}

async fn fetch<T: DeserializeOwned>(url: Url) -> Result<T, RepoError> {
    let body = body(url, 60, u64::MAX).await?;
    serde_json::from_slice(&body).map_err(|error| RepoError::Unexpected(error.to_string()))
}

async fn body(url: Url, seconds: u64, largest: u64) -> Result<Vec<u8>, RepoError> {
    let client = Client::builder()
        .user_agent(concat!("Gigaraft/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(seconds))
        .build()
        .map_err(network)?;
    let mut response = client.get(url).send().await.map_err(network)?;
    match response.status() {
        StatusCode::OK => {}
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => {
            return Err(RepoError::NotFoundOrPrivate);
        }
        StatusCode::TOO_MANY_REQUESTS => return Err(RepoError::TooManyRequests),
        status => return Err(RepoError::Unexpected(status.to_string())),
    }
    let mut body = Vec::new();
    while let Some(piece) = response.chunk().await.map_err(network)? {
        body.extend_from_slice(&piece);
        if body.len() as u64 > largest {
            return Err(RepoError::Unexpected("the answer is too long".into()));
        }
    }
    Ok(body)
}

/// What a key of the user is good for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    /// Whether the key opens files that need access. `None` if the site does not say it.
    pub reads_gated: Option<bool>,
    /// It could also change things in the account, which nobody here needs.
    pub can_write: bool,
}

/// Asks the site whose key this is.
pub async fn whoami(endpoint: &str, key: &str) -> Result<Person, RepoError> {
    let url = Url::parse(endpoint).and_then(|url| url.join("/api/whoami-v2"));
    let url = url.map_err(|_| RepoError::InvalidLink)?;
    let response = signed(Method::GET, url, key).await?;
    match response.status() {
        StatusCode::OK => {}
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            return Err(RepoError::NotFoundOrPrivate);
        }
        StatusCode::TOO_MANY_REQUESTS => return Err(RepoError::TooManyRequests),
        status => return Err(RepoError::Unexpected(status.to_string())),
    }
    let body = response.bytes().await.map_err(network)?;
    person(&body).ok_or_else(|| RepoError::Unexpected("no name".into()))
}

fn person(body: &[u8]) -> Option<Person> {
    let about: serde_json::Value = serde_json::from_slice(body).ok()?;
    let key = &about["auth"]["accessToken"];
    let role = key["role"].as_str();
    let reads_gated = match role {
        Some("read" | "write") => Some(true),
        _ => key["fineGrained"]["canReadGatedRepos"].as_bool(),
    };
    Some(Person {
        name: about["name"].as_str()?.to_owned(),
        reads_gated,
        can_write: role == Some("write"),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    Open,
    /// The site does not know the key.
    Refused,
    /// The person has not asked for access, or the owner has not decided yet.
    NotAdmitted,
}

/// Whether the person with this key may download the file. Nothing is downloaded.
pub async fn admission(url: &str, key: &str) -> Result<Admission, RepoError> {
    let url = Url::parse(url).map_err(|_| RepoError::InvalidLink)?;
    let status = signed(Method::HEAD, url, key).await?.status();
    match status {
        StatusCode::UNAUTHORIZED => Ok(Admission::Refused),
        StatusCode::FORBIDDEN => Ok(Admission::NotAdmitted),
        StatusCode::TOO_MANY_REQUESTS => Err(RepoError::TooManyRequests),
        // The file is on another server, which does not have to know any of this.
        status if status.is_success() || status.is_redirection() => Ok(Admission::Open),
        status => Err(RepoError::Unexpected(status.to_string())),
    }
}

/// Never follows a redirect, so that the key stays with the site it is for.
async fn signed(method: Method, url: Url, key: &str) -> Result<Response, RepoError> {
    let client = Client::builder()
        .user_agent(concat!("Gigaraft/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(network)?;
    client.request(method, url).bearer_auth(key).send().await.map_err(network)
}

fn network(error: reqwest::Error) -> RepoError {
    RepoError::Network(error.without_url().to_string())
}

/// The site answers with `false` or with the way access is granted.
fn is_gated(value: &serde_json::Value) -> bool {
    !matches!(value, serde_json::Value::Bool(false) | serde_json::Value::Null)
}

/// Decides where the file belongs on this computer. `taken` are the places of the others.
fn repo_file(
    path: String,
    size: u64,
    checksum: Checksum,
    url: String,
    taken: &mut HashSet<String>,
) -> Result<RepoFile, RepoError> {
    if path.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return Err(RepoError::Unexpected(format!("unsafe path {path:?}")));
    }
    let mut parts: Vec<String> = path.split('/').map(dm_engine::safe_file_name).collect();
    // Windows does not distinguish between upper and lower case.
    if !taken.insert(parts.join("/").to_lowercase()) {
        return Err(RepoError::Unexpected(format!("two files would become {path:?}")));
    }
    let name = parts.pop().unwrap_or_default();
    Ok(RepoFile { path, size, checksum, url, folder: parts.iter().collect(), name })
}

fn build(endpoint: &str, link: &Link, answer: Answer) -> Result<Repo, RepoError> {
    let prefix: &[&str] = if link.dataset { &["datasets"] } else { &[] };
    let mut files = Vec::new();
    let mut taken = HashSet::new();
    for sibling in answer.siblings {
        let path = sibling.rfilename;
        let wanted = link.inside.is_empty()
            || path.strip_prefix(&link.inside).is_some_and(|r| r.is_empty() || r.starts_with('/'));
        if !wanted {
            continue;
        }
        // The address names the commit: then the publisher can replace the file while it is
        // being downloaded, and it still arrives in the version that was chosen.
        let url = link.url(
            endpoint,
            prefix,
            ["resolve", &answer.sha].into_iter().chain(path.split('/')),
        )?;
        let checksum = match sibling.lfs {
            Some(lfs) => Checksum::Sha256(lfs.sha256),
            None => Checksum::GitBlob(sibling.blob_id),
        };
        files.push(repo_file(path, sibling.size, checksum, url.into(), &mut taken)?);
    }
    Ok(Repo {
        name: format!("{}/{}", link.owner, link.name),
        link: link.canonical(),
        commit: answer.sha,
        needs_login: is_gated(&answer.gated),
        by_hand: answer.gated == "manual",
        task: answer.pipeline_tag.or_else(|| {
            let talks = answer.tags.iter().any(|tag| tag == "conversational");
            talks.then(|| "text-generation".into())
        }),
        license: answer.tags.iter().find_map(|tag| tag.strip_prefix("license:")).map(Into::into),
        tags: answer.tags,
        files,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Good,
    Missing,
    WrongSize,
    /// The right size, but different content.
    Damaged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    /// Only looks at the size, which takes no time.
    Size,
    /// Reads everything and compares the checksum.
    Content,
}

/// Compares one file in the folder `root` with the repository.
pub fn check(root: &Path, file: &RepoFile, depth: Depth) -> io::Result<State> {
    let location = file.location(root);
    let size = match std::fs::metadata(&location) {
        Ok(found) => found.len(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(State::Missing),
        Err(error) => return Err(error),
    };
    if size != file.size {
        return Ok(State::WrongSize);
    }
    if depth == Depth::Content && verify(&location, &file.checksum, |_| true)? != Some(true) {
        return Ok(State::Damaged);
    }
    Ok(State::Good)
}

/// Reads the whole file and says whether it has this checksum. `progress` learns how many
/// bytes were read since the last time and may stop it, which gives `None`.
pub fn verify(
    path: &Path,
    checksum: &Checksum,
    progress: impl FnMut(u64) -> bool,
) -> io::Result<Option<bool>> {
    let mut file = File::open(path)?;
    let (found, expected) = match checksum {
        Checksum::Sha256(expected) => (hash(Sha256::new(), &mut file, progress)?, expected),
        Checksum::GitBlob(expected) => {
            let start = Sha1::new().chain_update(format!("blob {}\0", file.metadata()?.len()));
            (hash(start, &mut file, progress)?, expected)
        }
    };
    Ok(found.map(|found| found.eq_ignore_ascii_case(expected)))
}

fn hash(
    mut hasher: impl Digest,
    file: &mut File,
    mut progress: impl FnMut(u64) -> bool,
) -> io::Result<Option<String>> {
    let mut buffer = vec![0; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        if !progress(read as u64) {
            return Ok(None);
        }
    }
    Ok(Some(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect()))
}

/// Whether this is about a model instead of being a part of it. Nobody wants to download a model
/// again because of its description.
pub fn is_description(path: &str) -> bool {
    let name = path.to_lowercase();
    let ends = [
        ".md",
        ".txt",
        ".pdf",
        ".png",
        ".jpg",
        ".jpeg",
        ".gif",
        ".webp",
        ".svg",
        ".mp4",
        ".gitattributes",
        ".gitignore",
        "license",
        "notice",
    ];
    ends.iter().any(|end| name.ends_with(end))
}

/// Gives the file another name, because the user's file is never deleted, even if it is damaged
/// or outdated. Nothing happens if there is none.
pub fn move_aside(path: &Path, suffix: &str) -> io::Result<Option<PathBuf>> {
    if !path.exists() {
        return Ok(None);
    }
    for n in 0.. {
        let mut aside = path.as_os_str().to_owned();
        aside.push(if n == 0 { suffix.into() } else { format!("{suffix}{n}") });
        match dm_engine::move_new(path, Path::new(&aside)) {
            Ok(()) => return Ok(Some(aside.into())),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(link: &str, files: &str) -> Result<Repo, RepoError> {
        let answer = format!(r#"{{"sha":"c0","gated":false,"siblings":[{files}]}}"#);
        build(ENDPOINT, &Link::parse(link).unwrap(), serde_json::from_str(&answer).unwrap())
    }

    fn entry(path: &str) -> String {
        format!(r#"{{"rfilename":"{path}","blobId":"b0","size":5}}"#)
    }

    #[test]
    fn understands_links() {
        let link = |text: &str| {
            Link::parse(text).map(|l| {
                let kind = if l.dataset { "D" } else { "M" };
                format!("{kind} {}/{} {} {}", l.owner, l.name, l.revision, l.inside)
            })
        };
        let ok = |text: &str, expected: &str| assert_eq!(link(text).as_deref(), Some(expected));
        ok("Qwen/Qwen3-0.6B-GGUF", "M Qwen/Qwen3-0.6B-GGUF main ");
        ok(" https://huggingface.co/a/b?library=x ", "M a/b main ");
        ok("https://hf.co/a/b/tree/v1.0/sub%20dir", "M a/b v1.0 sub dir");
        ok("https://huggingface.co/a/b/blob/main/x/y.gguf", "M a/b main x/y.gguf");
        ok("https://huggingface.co/datasets/a/b", "D a/b main ");
        for bad in ["", "gpt2", "https://example.com/a/b", "a/..", "https://huggingface.co/a"] {
            assert_eq!(link(bad), None, "{bad}");
        }
    }

    #[test]
    fn recognizes_what_was_pasted() {
        let file = "https://huggingface.co/a/b/resolve/main/x/m%20n.gguf";
        assert_eq!(target(&file.replace("resolve", "blob")), Target::File(file.into()));
        assert_eq!(target(file), Target::File(file.into()));
        for page in ["https://huggingface.co/a/b", "https://hf.co/datasets/a/b/tree/main/x"] {
            assert_eq!(target(page), Target::Repository);
        }
        for other in ["https://example.com/a/b", "a/b", "https://huggingface.co/a"] {
            assert_eq!(target(other), Target::Elsewhere, "{other}");
        }
    }

    #[test]
    fn filters() {
        assert!(matches("a/Model-Q4_K_M.gguf", ""));
        assert!(matches("a/Model-Q4_K_M.gguf", "*q4_k_m*.gguf"));
        assert!(matches("a/Model-Q4_K_M.gguf", "q4"));
        assert!(!matches("a/Model-Q8_0.gguf", "*q4*.gguf"));
        assert!(!matches("a.gguf", ".gguf*a"));
    }

    #[test]
    fn knows_the_version_in_an_address() {
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let newest = "https://huggingface.co/o/n/resolve/main/a%20b/x%231.txt";
        let pinned = newest.replace("main", commit);
        assert_eq!(at_version(ENDPOINT, newest, Some(commit)).as_ref(), Some(&pinned));
        assert_eq!(at_version(ENDPOINT, &pinned, None).as_deref(), Some(newest));
        assert_eq!(at_version(ENDPOINT, "https://example.com/a/b/resolve/main/c", None), None);
        let origin = |url: &str| origin(ENDPOINT, url).unwrap();
        assert_eq!(origin(&pinned).commit.as_deref(), Some(commit));
        assert_eq!(Origin { commit: None, ..origin(&pinned) }, origin(newest));
        assert_eq!(origin(newest).link, "o/n/tree/main");
    }

    #[test]
    fn canonical_links_mean_the_same() {
        for text in ["a/b", "https://hf.co/datasets/a/b/tree/v1/x y/z"] {
            let link = Link::parse(text).unwrap();
            assert_eq!(Link::parse(&link.canonical()), Some(link));
        }
    }

    #[test]
    fn builds_addresses_and_safe_locations() {
        let files = [entry("a b/x#1.txt"), entry(".gitattributes"), entry("aux/c.bin")].join(",");
        let repo = repo("o/n", &files).unwrap();
        assert_eq!(repo.files[0].url, "https://huggingface.co/o/n/resolve/c0/a%20b/x%231.txt");
        let place = |i: usize| repo.files[i].location(Path::new("R"));
        assert_eq!(place(0), Path::new("R").join("a b").join("x#1.txt"));
        assert_eq!(place(1), Path::new("R").join(".gitattributes"));
        assert_eq!(place(2), Path::new("R").join("_aux").join("c.bin"));
    }

    #[test]
    fn refuses_dangerous_or_clashing_paths() {
        assert!(repo("o/n", &entry("../evil.exe")).is_err());
        assert!(repo("o/n", &entry("/evil.exe")).is_err());
        assert!(repo("o/n", &[entry("README.md"), entry("readme.md")].join(",")).is_err());
        let odd = repo("o/n", &entry(r"..\\..\\evil.exe")).unwrap();
        assert_eq!(odd.files[0].location(Path::new("R")), Path::new("R").join("evil.exe"));
    }

    #[test]
    fn a_link_to_a_folder_selects_only_that_folder() {
        let files = [entry("q4/a"), entry("q4x/b"), entry("c")].join(",");
        let repo = repo("https://huggingface.co/o/n/tree/main/q4", &files).unwrap();
        assert_eq!(repo.files.len(), 1);
        assert_eq!(repo.files[0].path, "q4/a");
    }
}
