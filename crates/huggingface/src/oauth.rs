// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Logging in with the browser: the person agrees on the page of the site, and the site hands
//! out keys that open only what was agreed to. Nobody here ever sees the password.

use reqwest::{Client, StatusCode, Url};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::{Duration, Method, RepoError, network, signed};

/// Who we are. The site reads the name and the allowed addresses there.
pub const CLIENT: &str = "https://gigaraft.com/.well-known/oauth-cimd";
/// The name of the person, and public files that they have been given access to. Nothing private,
/// and nothing that could change anything.
const SCOPE: &str = "openid profile gated-repos";

/// Has no `Debug` on purpose, so that it cannot end up in a log.
#[derive(Deserialize)]
pub struct Keys {
    #[serde(rename = "access_token")]
    pub key: String,
    /// Good for one exchange against new keys.
    #[serde(rename = "refresh_token")]
    pub renewal: String,
    /// Seconds.
    #[serde(rename = "expires_in")]
    pub lasts: u64,
    /// What the person has agreed to, if it is less than what was asked for.
    #[serde(default)]
    scope: Option<String>,
}

impl Keys {
    /// Without this the keys are of no use here.
    pub fn open_gated(&self) -> bool {
        let scope = self.scope.as_deref();
        scope.is_none_or(|scope| scope.split(' ').any(|part| part == "gated-repos"))
    }
}

#[derive(Debug)]
pub enum LoginError {
    /// The site does not accept it any more. The person has to log in again.
    Refused,
    /// It may work later.
    Later(RepoError),
}

impl From<RepoError> for LoginError {
    fn from(error: RepoError) -> Self {
        Self::Later(error)
    }
}

/// The page on which the person agrees. `secret` is only told when the keys are fetched, which
/// proves that it is the same program.
pub fn page(endpoint: &str, back: &str, state: &str, secret: &str) -> Result<Url, RepoError> {
    let mut url = place(endpoint, "/oauth/authorize")?;
    url.query_pairs_mut()
        .append_pair("client_id", CLIENT)
        .append_pair("redirect_uri", back)
        .append_pair("response_type", "code")
        .append_pair("scope", SCOPE)
        .append_pair("state", state)
        .append_pair("code_challenge", &encode(&Sha256::digest(secret)))
        .append_pair("code_challenge_method", "S256");
    Ok(url)
}

pub async fn fetch_keys(
    endpoint: &str,
    back: &str,
    code: &str,
    secret: &str,
) -> Result<Keys, LoginError> {
    let question = [
        ("grant_type", "authorization_code"),
        ("client_id", CLIENT),
        ("redirect_uri", back),
        ("code", code),
        ("code_verifier", secret),
    ];
    keys(endpoint, &question).await
}

pub async fn renew(endpoint: &str, renewal: &str) -> Result<Keys, LoginError> {
    let question =
        [("grant_type", "refresh_token"), ("client_id", CLIENT), ("refresh_token", renewal)];
    keys(endpoint, &question).await
}

/// Makes the keys useless, wherever they are.
pub async fn revoke(endpoint: &str, renewal: &str) -> Result<(), RepoError> {
    let question = [("client_id", CLIENT), ("token", renewal)];
    send(endpoint, "/oauth/revoke", &question).await.map(drop)
}

/// The name of the person.
pub async fn name(endpoint: &str, key: &str) -> Result<String, RepoError> {
    #[derive(Deserialize)]
    struct About {
        preferred_username: String,
    }
    let answer = signed(Method::GET, place(endpoint, "/oauth/userinfo")?, key).await?;
    let about: About = serde_json::from_slice(&answer.bytes().await.map_err(network)?)
        .map_err(|_| RepoError::Unexpected("no name".into()))?;
    Ok(about.preferred_username)
}

async fn keys(endpoint: &str, question: &[(&str, &str)]) -> Result<Keys, LoginError> {
    let answer = send(endpoint, "/oauth/token", question).await?;
    match answer.status() {
        StatusCode::OK => {}
        StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED => {
            #[derive(Deserialize)]
            struct Refusal {
                error: String,
            }
            let refusal = serde_json::from_slice(&answer.bytes().await.map_err(network)?);
            let why = refusal.map_or_else(|_| "unknown".into(), |refusal: Refusal| refusal.error);
            // Anything else can be a mistake of the site or of ours, and the login is still good.
            if why == "invalid_grant" {
                return Err(LoginError::Refused);
            }
            return Err(RepoError::Unexpected(why).into());
        }
        StatusCode::TOO_MANY_REQUESTS => return Err(RepoError::TooManyRequests.into()),
        status => return Err(RepoError::Unexpected(status.to_string()).into()),
    }
    let answer = answer.bytes().await.map_err(network)?;
    // What the parser says could contain a part of the keys.
    let broken = |_| RepoError::Unexpected("no keys".into());
    Ok(serde_json::from_slice(&answer).map_err(broken)?)
}

async fn send(
    endpoint: &str,
    path: &str,
    question: &[(&str, &str)],
) -> Result<reqwest::Response, RepoError> {
    let client = Client::builder()
        .user_agent(concat!("Gigaraft/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(network)?;
    // Forms are written like the question in an address.
    let mut form = place(endpoint, "/")?;
    form.query_pairs_mut().extend_pairs(question);
    client
        .post(place(endpoint, path)?)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form.query().unwrap_or_default().to_owned())
        .send()
        .await
        .map_err(network)
}

fn place(endpoint: &str, path: &str) -> Result<Url, RepoError> {
    Url::parse(endpoint).and_then(|url| url.join(path)).map_err(|_| RepoError::InvalidLink)
}

/// Base64 for addresses, without the signs at the end.
pub fn encode(bytes: &[u8]) -> String {
    const SIGNS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut text = String::new();
    for three in bytes.chunks(3) {
        let all = three.iter().fold(0u32, |all, byte| all << 8 | u32::from(*byte))
            << (8 * (3 - three.len()));
        for at in 0..=three.len() {
            text.push(SIGNS[(all >> (18 - 6 * at) & 63) as usize].into());
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_as_the_standard_says() {
        // The example of RFC 7636.
        let url = page(
            "https://huggingface.co",
            "http://127.0.0.1:5000/callback",
            "s",
            "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
        );
        let url = url.unwrap();
        let asked = |name: &str| url.query_pairs().find(|(key, _)| key == name).unwrap().1;
        assert_eq!(asked("code_challenge"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(asked("redirect_uri"), "http://127.0.0.1:5000/callback");
        assert_eq!([encode(b"f"), encode(b"fo"), encode(b"")], ["Zg", "Zm8", ""]);
    }
}
