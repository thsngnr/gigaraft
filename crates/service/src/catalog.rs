// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! The list of new models. We publish it, so the app accepts nothing that we did not sign.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use serde_json::Value;
use tokio::time::Instant;

/// The public half of the key that signs the list.
const KEY: [u8; 32] = [
    0x23, 0x7d, 0x17, 0xaa, 0x73, 0xf4, 0x9f, 0x4e, 0xde, 0xc4, 0x15, 0x9e, 0x98, 0x21, 0xa5, 0x6c,
    0x69, 0x7f, 0x3e, 0x12, 0x63, 0x34, 0x01, 0x1d, 0x0f, 0x75, 0x29, 0x04, 0xb9, 0x5d, 0x3f, 0xf1,
];
/// Our own name, because some networks cut every connection to pages.dev.
const ADDRESS: &str = "https://models.gigaraft.com/catalog.json";
const LARGEST: usize = 4 * 1024 * 1024;
const REFRESH: Duration = Duration::from_secs(60 * 60);
/// After a failure.
const RETRY: Duration = Duration::from_secs(5 * 60);
const PATIENCE: Duration = Duration::from_secs(4);

#[derive(Deserialize)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Clone, Debug, Deserialize)]
struct List {
    version: u32,
    /// Seconds since 1970, so that a newer list always has a larger number.
    number: u64,
    entries: Vec<Value>,
}

pub struct Catalog {
    /// The newest list that was accepted so far.
    cache: PathBuf,
    address: String,
    state: Mutex<State>,
}

struct State {
    list: Option<List>,
    next_attempt: Instant,
}

impl Catalog {
    pub fn open(folder: &Path) -> Self {
        let cache = folder.join("catalog.json");
        let shipped = std::env::current_exe().ok().map(|path| path.with_file_name("catalog.json"));
        let list = [Some(cache.clone()), shipped]
            .into_iter()
            .flatten()
            .filter_map(|path| accept(&std::fs::read(path).ok()?, &KEY))
            .max_by_key(|list| list.number);
        let address = std::env::var("DM_CATALOG").unwrap_or_else(|_| ADDRESS.into());
        let state = Mutex::new(State { list, next_attempt: Instant::now() });
        Self { cache, address, state }
    }

    /// The newest list and its date. Tries to get a newer one if it is time for that.
    pub async fn get(&self) -> Option<(u64, Vec<Value>)> {
        let due = {
            let mut state = self.state();
            let due = state.next_attempt <= Instant::now();
            if due {
                state.next_attempt = Instant::now() + RETRY;
            }
            due
        };
        if due
            && let Ok(Some(bytes)) = tokio::time::timeout(PATIENCE, download(&self.address)).await
        {
            self.offer(&bytes);
        }
        self.state().list.as_ref().map(|list| (list.number, list.entries.clone()))
    }

    fn offer(&self, bytes: &[u8]) {
        let Some(list) = accept(bytes, &KEY) else { return };
        let mut state = self.state();
        state.next_attempt = Instant::now() + REFRESH;
        // Somebody could offer an old list to bring back an entry that was removed since.
        if state.list.as_ref().is_none_or(|known| known.number < list.number) {
            state.list = Some(list);
            // Without the file the list is only loaded again next time.
            let draft = self.cache.with_extension("draft");
            let _ =
                std::fs::write(&draft, bytes).and_then(|()| std::fs::rename(&draft, &self.cache));
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

async fn download(address: &str) -> Option<Vec<u8>> {
    let mut response = reqwest::get(address).await.ok()?.error_for_status().ok()?;
    let mut bytes = Vec::new();
    while let Some(piece) = response.chunk().await.ok()? {
        if bytes.len() + piece.len() > LARGEST {
            return None;
        }
        bytes.extend_from_slice(&piece);
    }
    Some(bytes)
}

fn accept(bytes: &[u8], key: &[u8; 32]) -> Option<List> {
    let envelope: Envelope = serde_json::from_slice(bytes).ok()?;
    let text = envelope.signature.as_bytes();
    let mut signature = [0; 64];
    if text.len() != 128 || !text.is_ascii() {
        return None;
    }
    for (byte, digits) in signature.iter_mut().zip(text.chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()?;
    }
    let message = format!("model-catalog-v1\n{}", envelope.payload);
    VerifyingKey::from_bytes(key)
        .ok()?
        .verify_strict(message.as_bytes(), &Signature::from_bytes(&signature))
        .ok()?;
    serde_json::from_str(&envelope.payload).ok().filter(|list: &List| list.version == 1)
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::{Signer, SigningKey};

    use super::*;

    #[test]
    fn accepts_only_what_was_signed() {
        let key = SigningKey::from_bytes(&[7; 32]);
        let public = key.verifying_key().to_bytes();
        let make = |payload: &str| {
            let signature = key.sign(format!("model-catalog-v1\n{payload}").as_bytes());
            let hex: String = signature.to_bytes().iter().map(|b| format!("{b:02x}")).collect();
            serde_json::json!({ "payload": payload, "signature": hex }).to_string()
        };
        let good = make(r#"{"version":1,"number":5,"entries":[{"repo":"a/b"}]}"#);
        assert_eq!(accept(good.as_bytes(), &public).unwrap().number, 5);
        assert!(accept(good.as_bytes(), &KEY).is_none(), "another key");
        assert!(accept(good.replace("a/b", "a/c").as_bytes(), &public).is_none(), "changed");
        assert!(
            accept(make(r#"{"version":2,"number":5,"entries":[]}"#).as_bytes(), &public).is_none()
        );
        assert!(accept(b"{}", &public).is_none());
    }
}
