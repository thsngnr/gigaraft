// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Searches the site directly from the computer of the user.

use std::collections::HashSet;

use reqwest::Url;
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;

use crate::{RepoError, Site, fetch};

/// The site gives no more at once, and people get to see no more.
const PAGE: usize = 1000;
/// Each task is a question of its own. Together they show no more than this, or the best of a
/// large task would be missing while those of a small one are there.
const PAGE_OF_TASKS: usize = 500;

/// In names of repositories that nobody asked for. Whoever searches for them finds them.
const UNASKED: [&str; 7] = ["nsfw", "porn", "hentai", "nude", "sex", "xxx", "erotic"];

/// The site only knows the direction from the most to the least.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Order {
    Downloads,
    Likes,
    Newest,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Wish {
    /// Everything on the site if empty.
    pub text: String,
    #[serde(rename = "gguf")]
    pub only_gguf: bool,
    /// As the site calls them, for example `text-to-image`. All if empty.
    pub tasks: Vec<String>,
    pub order: Order,
    #[serde(default)]
    pub site: Site,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Results {
    pub found: Vec<Found>,
    /// The site has more than this.
    pub more: bool,
    /// What everything in the list has at least, if the rest was left out.
    pub least: Option<Least>,
}

/// Hundreds of repositories appear every day, and nearly all of them are attempts of one person.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Least {
    pub downloads: u64,
    pub likes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    /// `owner/name`
    pub repo: String,
    /// What opens it, if it is not on the site that is meant without saying so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    pub task: Option<String>,
    /// In the last 30 days. Other sites only know how often it was downloaded ever.
    pub downloads: u64,
    pub likes: u64,
    /// As the site writes it, for example `2026-12-24T22:54:27.000Z`.
    pub created: Option<String>,
    /// Contains files for programs that run models on ordinary computers.
    pub gguf: bool,
    pub needs_login: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    id: String,
    #[serde(rename = "pipeline_tag")]
    task: Option<String>,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    likes: u64,
    created_at: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    gated: serde_json::Value,
}

pub async fn search(endpoint: &str, wish: &Wish) -> Result<Results, RepoError> {
    // The newest ones alone would only be those of today, if the text is a common one.
    let sorts: &[&str] = match wish.order {
        Order::Downloads => &["downloads"],
        Order::Likes => &["likes"],
        Order::Newest if wish.text.trim().is_empty() => &["trendingScore", "downloads"],
        Order::Newest => &["createdAt", "trendingScore"],
    };
    let limit = if wish.tasks.is_empty() { PAGE } else { PAGE_OF_TASKS };
    let tasks: Vec<Option<&str>> = match &wish.tasks[..] {
        [] => vec![None],
        tasks => tasks.iter().map(|task| Some(task.as_str())).collect(),
    };
    let mut questions = JoinSet::new();
    for sort in sorts {
        for task in &tasks {
            questions.spawn(fetch::<Vec<Entry>>(address(endpoint, wish, sort, *task, limit)?));
        }
    }
    let mut found = Vec::new();
    let mut more = false;
    while let Some(answer) = questions.join_next().await {
        let entries = answer.map_err(|error| RepoError::Unexpected(error.to_string()))??;
        more |= entries.len() >= limit;
        found.extend(entries.into_iter().map(Found::from));
    }
    Ok(arrange(found, more, limit, wish))
}

pub(crate) fn arrange(mut found: Vec<Found>, mut more: bool, most: usize, wish: &Wish) -> Results {
    let mut seen = HashSet::new();
    found.retain(|model| seen.insert(model.repo.clone()));
    let browsing = wish.text.trim().is_empty();
    if browsing {
        found.retain(|model| !is_unasked(&model.repo));
    }
    let mut least = None;
    if wish.order == Order::Newest {
        let floor = if browsing {
            Least { downloads: 1000, likes: 20 }
        } else {
            Least { downloads: 100, likes: 1 }
        };
        let known =
            |model: &Found| model.downloads >= floor.downloads && model.likes >= floor.likes;
        // Somebody who looks for a little known model still finds it.
        if found.iter().any(known) && !found.iter().all(known) {
            found.retain(known);
            least = Some(floor);
        }
    }
    found.sort_by(|a, b| {
        let first = match wish.order {
            Order::Downloads => b.downloads.cmp(&a.downloads),
            Order::Likes => b.likes.cmp(&a.likes),
            Order::Newest => b.created.cmp(&a.created),
        };
        first.then(b.downloads.cmp(&a.downloads)).then_with(|| a.repo.cmp(&b.repo))
    });
    more |= found.len() > most;
    found.truncate(most);
    Results { found, more, least }
}

fn is_unasked(repo: &str) -> bool {
    repo.split(|letter: char| !letter.is_ascii_alphabetic())
        .any(|word| UNASKED.iter().any(|unasked| word.eq_ignore_ascii_case(unasked)))
}

fn address(
    endpoint: &str,
    wish: &Wish,
    sort: &str,
    task: Option<&str>,
    limit: usize,
) -> Result<Url, RepoError> {
    let mut url = Url::parse(endpoint).map_err(|_| RepoError::InvalidLink)?;
    url.path_segments_mut()
        .map_err(|()| RepoError::InvalidLink)?
        .pop_if_empty()
        .extend(["api", "models"]);
    {
        let mut query = url.query_pairs_mut();
        let text = wish.text.trim();
        if !text.is_empty() {
            query.append_pair("search", text);
        }
        if wish.only_gguf {
            query.append_pair("filter", "gguf");
        }
        if let Some(task) = task {
            query.append_pair("pipeline_tag", task);
        }
        let limit = limit.to_string();
        for (name, value) in [("sort", sort), ("direction", "-1"), ("limit", &limit)] {
            query.append_pair(name, value);
        }
        for field in ["pipeline_tag", "downloads", "likes", "createdAt", "tags", "gated"] {
            query.append_pair("expand[]", field);
        }
    }
    Ok(url)
}

impl From<Entry> for Found {
    fn from(entry: Entry) -> Self {
        let has = |wanted: &str| entry.tags.iter().any(|tag| tag == wanted);
        Self {
            gguf: has("gguf"),
            link: None,
            needs_login: crate::is_gated(&entry.gated),
            // Many copies of well known models do not say what they are for.
            task: entry
                .task
                .clone()
                .or_else(|| has("conversational").then(|| "text-generation".into())),
            repo: entry.id,
            downloads: entry.downloads,
            likes: entry.likes,
            created: entry.created_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(repo: &str, downloads: u64, likes: u64, day: &str) -> Found {
        Found {
            link: None,
            repo: repo.into(),
            task: None,
            downloads,
            likes,
            created: Some(format!("2026-12-{day}T00:00:00.000Z")),
            gguf: true,
            needs_login: false,
        }
    }

    fn order(found: Vec<Found>, text: &str, order: Order) -> (String, Option<Least>) {
        let wish = Wish {
            text: text.into(),
            only_gguf: true,
            tasks: vec![],
            order,
            site: Site::HuggingFace,
        };
        let results = arrange(found, false, 4, &wish);
        let names: Vec<_> = results.found.iter().map(|model| model.repo.as_str()).collect();
        (names.join(" "), results.least)
    }

    #[test]
    fn puts_what_was_asked_for_first() {
        let all = || {
            vec![
                model("a/old", 9000, 30, "01"),
                model("a/new", 5000, 50, "30"),
                model("a/new", 5000, 50, "30"),
                model("a/empty", 0, 0, "31"),
                model("a/Hot_NSFW", 7000, 40, "29"),
            ]
        };
        let names = |text, by| order(all(), text, by).0;
        assert_eq!(names("x", Order::Downloads), "a/old a/Hot_NSFW a/new a/empty");
        assert_eq!(names("x", Order::Likes), "a/new a/Hot_NSFW a/old a/empty");
        let (newest, least) = order(all(), "x", Order::Newest);
        assert_eq!(newest, "a/new a/Hot_NSFW a/old");
        assert_eq!(least, Some(Least { downloads: 100, likes: 1 }));
        // Without a text nobody asked for that one.
        assert_eq!(names(" ", Order::Newest), "a/new a/old");
        // The only one there is stays.
        let (rare, least) = order(vec![model("a/rare", 3, 0, "31")], "rare", Order::Newest);
        assert_eq!((rare.as_str(), least), ("a/rare", None));
        let wish = Wish {
            text: "x".into(),
            only_gguf: true,
            tasks: vec![],
            order: Order::Likes,
            site: Site::HuggingFace,
        };
        let first = arrange(all(), false, 1, &wish);
        assert_eq!((first.found.len(), first.more), (1, true));
    }
}
