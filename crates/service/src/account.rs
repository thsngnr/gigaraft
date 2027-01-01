// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! The key of the user for Hugging Face. Windows keeps it, encrypted for this Windows user, in
//! its Credential Manager. It is in no file, list or log of the program, and it is sent only to
//! the site it is for.

use std::sync::{Mutex, MutexGuard, PoisonError};

use dm_engine::{Engine, ErrorKind, Status};
use dm_huggingface::{Admission, Repo, RepoError};
use serde::Deserialize;
use serde_json::{Value, json};
use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, FILETIME, GetLastError};
use windows_sys::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW,
    CredWriteW,
};

use crate::protocol::Failure;

/// Hugging Face uses fewer than 50 characters.
const LONGEST: usize = 300;

/// Cannot be shown by mistake.
#[derive(Clone, Deserialize)]
pub struct Key(String);

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key")
    }
}

#[derive(Clone)]
struct Account {
    name: String,
    key: String,
}

pub struct Accounts {
    endpoint: String,
    target: Vec<u16>,
    current: Mutex<Option<Account>>,
    /// One change after the other: a slow answer must not bring back who has logged out.
    turn: tokio::sync::Mutex<()>,
}

fn failure(kind: &'static str, detail: impl Into<String>) -> Failure {
    Failure { kind, detail: detail.into() }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// A mirror could keep the key, so it never gets one.
fn is_the_site(endpoint: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(endpoint) else { return false };
    match url.host_str() {
        Some("huggingface.co") => url.scheme() == "https" && url.port().is_none(),
        // Only tests have the site on this computer.
        host => host == Some("127.0.0.1"),
    }
}

impl Accounts {
    pub fn open(endpoint: &str) -> Self {
        // Tests must not touch the key of the person.
        let place = std::env::var("DM_KEYS").unwrap_or_else(|_| "Gigaraft".into());
        let target = wide(&format!("{place}:huggingface.co"));
        let current = if is_the_site(endpoint) { read(&target) } else { None };
        Self {
            endpoint: endpoint.into(),
            target,
            current: Mutex::new(current),
            turn: Default::default(),
        }
    }

    fn current(&self) -> MutexGuard<'_, Option<Account>> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells the engine who the user is.
    pub fn introduce(&self, engine: &Engine) {
        let key = self.current().as_ref().map(|account| account.key.clone());
        engine.log_in(&self.endpoint, key);
    }

    pub fn describe(&self) -> Value {
        json!({ "name": self.current().as_ref().map(|account| &account.name) })
    }

    pub async fn sign_in(&self, engine: &Engine, key: Key) -> Result<Value, Failure> {
        if !is_the_site(&self.endpoint) {
            return Err(failure("login-mirror", ""));
        }
        let key = key.0.trim();
        let is_possible = key.len() <= LONGEST && key.bytes().all(|byte| byte.is_ascii_graphic());
        if key.is_empty() || !is_possible {
            return Err(failure("login-refused", "this cannot be a key"));
        }
        let _turn = self.turn.lock().await;
        let person = dm_huggingface::whoami(&self.endpoint, key).await.map_err(|error| {
            match error {
                // It does not say more about a key that it does not know.
                RepoError::NotFoundOrPrivate => failure("login-refused", "unknown key"),
                other => other.into(),
            }
        })?;
        if person.reads_gated == Some(false) {
            return Err(failure("login-too-little", "the key does not open gated repositories"));
        }
        let account = Account { name: person.name.clone(), key: key.into() };
        write(&self.target, &account)?;
        *self.current() = Some(account);
        self.introduce(engine);
        // What had stopped because of this can go on.
        for info in engine.list().unwrap_or_default() {
            let waits = info.error.as_ref().is_some_and(|error| {
                matches!(error.kind, ErrorKind::LoginNeeded | ErrorKind::LoginRefused)
            });
            if info.status == Status::Failed && waits {
                // The person can still do it with the button.
                let _ = engine.enqueue(info.id);
            }
        }
        Ok(json!({ "name": person.name, "canWrite": person.can_write }))
    }

    /// The key stays valid on the site until the person deletes it there.
    pub async fn sign_out(&self, engine: &Engine) -> Result<(), Failure> {
        let _turn = self.turn.lock().await;
        // SAFETY: the name ends with a zero.
        let done = unsafe { CredDeleteW(self.target.as_ptr(), CRED_TYPE_GENERIC, 0) };
        // SAFETY: no conditions.
        if done == 0 && unsafe { GetLastError() } != ERROR_NOT_FOUND {
            return Err(failure("not-saved", std::io::Error::last_os_error().to_string()));
        }
        *self.current() = None;
        self.introduce(engine);
        Ok(())
    }

    /// What stands between the person and the files of this repository, or whether the site has
    /// confirmed that they are admitted to it.
    pub async fn access(&self, repo: &Repo) -> Result<bool, &'static str> {
        if !repo.needs_login {
            return Ok(false);
        }
        if repo.link.starts_with("modelscope.cn/") || !is_the_site(&self.endpoint) {
            return Err("unsupported");
        }
        let Some(account) = self.current().clone() else { return Err("login-needed") };
        // Descriptions can be open to everybody although the model is not.
        let Some(file) = repo.files.iter().max_by_key(|file| file.size) else { return Ok(false) };
        match dm_huggingface::admission(&file.url, &account.key).await {
            Ok(Admission::Open) => Ok(true),
            Ok(Admission::Refused) => Err("login-refused"),
            Ok(Admission::NotAdmitted) => Err("not-admitted"),
            // Then the download will show it.
            Err(_) => Ok(false),
        }
    }
}

fn read(target: &[u16]) -> Option<Account> {
    let mut found: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: the name ends with a zero, and `found` is only used if the call succeeds.
    if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) } == 0 {
        return None;
    }
    // SAFETY: Windows has filled the structure. Both parts are copied before it is freed.
    unsafe {
        let credential = &*found;
        let key = if credential.CredentialBlob.is_null() {
            None
        } else {
            let size = credential.CredentialBlobSize as usize;
            let bytes = std::slice::from_raw_parts(credential.CredentialBlob, size);
            String::from_utf8(bytes.to_vec()).ok()
        };
        let mut name = Vec::new();
        if !credential.UserName.is_null() {
            let mut at = credential.UserName;
            while *at != 0 {
                name.push(*at);
                at = at.add(1);
            }
        }
        CredFree(found.cast());
        Some(Account { name: String::from_utf16_lossy(&name), key: key? })
    }
}

fn write(target: &[u16], account: &Account) -> Result<(), Failure> {
    let (mut target, mut name) = (target.to_vec(), wide(&account.name));
    let mut key = account.key.clone().into_bytes();
    let credential = CREDENTIALW {
        Flags: 0,
        Type: CRED_TYPE_GENERIC,
        TargetName: target.as_mut_ptr(),
        Comment: std::ptr::null_mut(),
        LastWritten: FILETIME::default(),
        CredentialBlobSize: key.len() as u32,
        CredentialBlob: key.as_mut_ptr(),
        // Does not travel to other computers of a company network.
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        AttributeCount: 0,
        Attributes: std::ptr::null_mut(),
        TargetAlias: std::ptr::null_mut(),
        UserName: name.as_mut_ptr(),
    };
    // SAFETY: everything the structure points to lives until the end of this function.
    if unsafe { CredWriteW(&credential, 0) } == 0 {
        return Err(failure("not-saved", std::io::Error::last_os_error().to_string()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_keeps_the_key() {
        let target = wide(&format!("Gigaraft-test-{}:huggingface.co", std::process::id()));
        assert!(read(&target).is_none());
        let account = Account { name: "someone".into(), key: "hf_test".into() };
        write(&target, &account).unwrap_or_else(|error| panic!("{}", error.detail));
        let back = read(&target).expect("the key");
        assert_eq!((back.name.as_str(), back.key.as_str()), ("someone", "hf_test"));
        // SAFETY: the name ends with a zero.
        assert_ne!(unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) }, 0);
        assert!(read(&target).is_none());
    }

    #[test]
    fn a_mirror_gets_no_key() {
        assert!(is_the_site("https://huggingface.co"));
        for other in
            ["http://huggingface.co", "https://hf-mirror.com", "https://huggingface.co.x.y"]
        {
            assert!(!is_the_site(other), "{other}");
        }
        assert_eq!(format!("{:?}", Key("hf_secret".into())), "Key");
    }
}
