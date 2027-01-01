// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Finds the same content on another site, for when the first one does not deliver.
//!
//! Only the checksum counts. Equal names prove nothing.

use percent_encoding::percent_decode_str;
use reqwest::Url;
use serde::Deserialize;

use crate::{RepoError, list, modelscope};

pub const MODELSCOPE: &str = "https://modelscope.cn";

/// Where the sites are. Tests and mirrors use other addresses.
#[derive(Clone, Debug)]
pub struct Sites {
    pub huggingface: String,
    pub modelscope: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Site {
    #[default]
    HuggingFace,
    ModelScope,
}

impl Site {
    pub fn name(self) -> &'static str {
        match self {
            Self::HuggingFace => "Hugging Face",
            Self::ModelScope => "ModelScope",
        }
    }
}

/// The repository that a link to a file belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub site: Site,
    /// `owner/name`
    pub repo: String,
}

impl Source {
    /// Only for models. The sites organize their data sets differently.
    pub fn of(sites: &Sites, link: &str) -> Option<Self> {
        let link = Url::parse(link).ok()?;
        let within = |endpoint: &str| {
            Url::parse(endpoint).is_ok_and(|endpoint| endpoint.origin() == link.origin())
        };
        let parts: Vec<_> = link.path_segments()?.collect();
        let (site, parts) = match parts.as_slice() {
            ["models", rest @ ..] if within(&sites.modelscope) => (Site::ModelScope, rest),
            rest if within(&sites.huggingface) => (Site::HuggingFace, rest),
            _ => return None,
        };
        let [owner, name, "resolve", _, _, ..] = parts else { return None };
        let readable = |part: &str| percent_decode_str(part).decode_utf8_lossy().into_owned();
        Some(Self { site, repo: format!("{}/{}", readable(owner), readable(name)) })
    }

    pub fn other(&self) -> Site {
        match self.site {
            Site::HuggingFace => Site::ModelScope,
            Site::ModelScope => Site::HuggingFace,
        }
    }
}

/// Links on the other site to files with these SHA-256 checksums, in the same order.
pub async fn elsewhere(
    sites: &Sites,
    source: &Source,
    wanted: &[&str],
) -> Result<Vec<Option<String>>, RepoError> {
    let offers: Vec<(String, String)> = match source.other() {
        Site::HuggingFace => {
            let repo = list(&sites.huggingface, &source.repo).await?;
            let known = |file: crate::RepoFile| Some((file.sha256()?.to_owned(), file.url));
            // Without a login its files cannot be downloaded.
            if repo.needs_login {
                vec![]
            } else {
                repo.files.into_iter().filter_map(known).collect()
            }
        }
        Site::ModelScope => {
            let (_, files) = modelscope::files(&sites.modelscope, &source.repo, "master").await?;
            let known = |file: crate::RepoFile| Some((file.sha256()?.to_owned(), file.url));
            files.into_iter().filter_map(known).collect()
        }
    };
    let find = |hash: &&str| {
        let found = offers.iter().find(|(offered, _)| offered.eq_ignore_ascii_case(hash));
        found.map(|(_, link)| link.clone())
    };
    Ok(wanted.iter().map(find).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_which_repository_a_link_belongs_to() {
        let sites = Sites { huggingface: crate::ENDPOINT.into(), modelscope: MODELSCOPE.into() };
        let of = |link: &str| Source::of(&sites, link).map(|source| (source.site, source.repo));
        let here = |site| Some((site, "Qwen/Qwen3-8B".to_owned()));
        let link = "https://huggingface.co/Qwen/Qwen3-8B/resolve/main/a/b.gguf";
        assert_eq!(of(link), here(Site::HuggingFace));
        let link = "https://modelscope.cn/models/Qwen/Qwen3-8B/resolve/master/b.gguf";
        assert_eq!(of(link), here(Site::ModelScope));
        for other in [
            "https://huggingface.co/datasets/a/b/resolve/main/c.bin",
            "https://huggingface.co/a/b",
            "https://example.com/a/b/resolve/main/c.bin",
            "nothing",
        ] {
            assert_eq!(of(other), None, "{other}");
        }
    }
}
