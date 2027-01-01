// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Who the user is, for sites that give some files only to known users.

use std::sync::{PoisonError, RwLock};

use reqwest::{RequestBuilder, Response, Url};

use crate::error::{EngineError, ErrorKind};
use crate::http::{Refusal, is_gated};

/// A key for one site. Has no `Debug` on purpose, so that it cannot end up in a log.
#[derive(Default)]
pub(crate) struct Login {
    site: RwLock<Option<(Url, String)>>,
}

impl Login {
    /// Returns false if everybody on the way could read the key.
    pub fn set(&self, site: &str, key: Option<String>) -> bool {
        let site = Url::parse(site).ok().filter(is_private);
        let is_safe = site.is_some();
        let new = site.zip(key);
        *self.site.write().unwrap_or_else(PoisonError::into_inner) = new;
        is_safe
    }

    /// The key, if it is for the site of this address.
    fn key(&self, url: &Url) -> Option<String> {
        let site = self.site.read().unwrap_or_else(PoisonError::into_inner);
        let (site, key) = site.as_ref()?;
        (site.origin() == url.origin()).then(|| key.clone())
    }

    /// Adds the key if the request goes to its site. When the site leads to
    /// another server, the key is not sent there.
    pub fn sign(&self, request: RequestBuilder) -> RequestBuilder {
        let (client, request) = request.build_split();
        match request {
            Ok(request) => {
                let key = self.key(request.url());
                let request = RequestBuilder::from_parts(client, request);
                match key {
                    Some(key) => request.bearer_auth(key),
                    None => request,
                }
            }
            // Cannot happen with an address that has been parsed. The server will say no.
            Err(_) => client.get("http://invalid.invalid"),
        }
    }

    /// Whether the site would give this file to somebody it knows, and we can say who it is for.
    pub fn can_open(&self, response: &Response) -> bool {
        is_gated(response) && self.key(response.url()).is_some()
    }

    /// Trying again is useless until the user has done something. If there is a key, it has
    /// been sent: a request that is refused without it is repeated with it.
    pub fn explain(&self, response: &Response, refusal: Refusal) -> Refusal {
        if !is_gated(response) {
            return refusal;
        }
        let kind = match (self.key(response.url()).is_some(), response.status().as_u16()) {
            (false, _) => ErrorKind::LoginNeeded,
            (true, 401) => ErrorKind::LoginRefused,
            (true, _) => ErrorKind::NotAdmitted,
        };
        let detail = format!("the server answered {}", response.status());
        Refusal::Permanent(EngineError::new(kind, detail))
    }
}

fn is_private(url: &Url) -> bool {
    url.scheme() == "https" || matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gives_the_key_only_to_its_site() {
        let login = Login::default();
        let key = |url: &str| login.key(&Url::parse(url).unwrap());
        assert!(login.set("https://site.test", Some("secret".into())));
        assert_eq!(key("https://site.test/a/b").as_deref(), Some("secret"));
        for other in ["http://site.test/a", "https://site.test:8443/a", "https://cdn.site.test/a"] {
            assert_eq!(key(other), None, "{other}");
        }
        assert!(!login.set("http://site.test", Some("secret".into())));
        assert_eq!(key("http://site.test/a"), None);
    }
}
