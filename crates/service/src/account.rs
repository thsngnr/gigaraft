// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! The key of the user for Hugging Face. Windows keeps it, encrypted for this Windows user, in
//! its Credential Manager. It is in no file, list or log of the program, and it is sent only to
//! the site it is for.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dm_engine::{Engine, ErrorKind, Status};
use dm_huggingface::oauth::{self, Keys, LoginError};
use dm_huggingface::{Admission, Repo, RepoError};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;
use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, FILETIME, GetLastError};
use windows_sys::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW,
    CredWriteW,
};

use crate::browser::Visit;
use crate::protocol::Failure;

/// Hugging Face uses fewer than 50 characters.
const LONGEST: usize = 300;
/// Keys from the browser are replaced so long before they end.
const EARLY: u64 = 20 * 60;
/// Marks what the browser login has left, among keys that were pasted.
const RENEWAL: &str = "renewal:";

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
    /// Empty if it has ended while the program was not running.
    key: String,
    /// Only after a login with the browser.
    renewal: Option<Renewal>,
}

#[derive(Clone)]
struct Renewal {
    /// Good for one exchange against new keys.
    secret: String,
    /// When the key ends, in seconds since 1970.
    ends: u64,
}

impl Account {
    fn is_due(&self) -> bool {
        self.renewal.as_ref().is_some_and(|renewal| renewal.ends < now() + EARLY)
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// How a login with the browser went, for whoever waits for it.
type Outcome = Option<Result<String, &'static str>>;

pub struct Accounts {
    endpoint: String,
    target: Vec<u16>,
    /// For the key that the browser login gives for a few hours.
    brief: Vec<u16>,
    current: Mutex<Option<Account>>,
    /// The site has ended the login of this person.
    lapsed: Mutex<Option<String>>,
    engine: OnceLock<Engine>,
    /// The login that is going on in the browser.
    visit: Mutex<Option<(tokio::task::AbortHandle, watch::Receiver<Outcome>)>>,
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
        let brief = wide(&format!("{place}:huggingface.co:session"));
        let current = if is_the_site(endpoint) { load(&target, &brief) } else { None };
        Self {
            endpoint: endpoint.into(),
            target,
            brief,
            current: Mutex::new(current),
            lapsed: Mutex::default(),
            engine: OnceLock::new(),
            visit: Mutex::default(),
            turn: Default::default(),
        }
    }

    fn current(&self) -> MutexGuard<'_, Option<Account>> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells the engine who the user is.
    pub fn introduce(&self, engine: &Engine) {
        let _ = self.engine.set(engine.clone());
        let key = self.current().as_ref().map(|account| account.key.clone());
        let key = key.filter(|key| !key.is_empty());
        engine.log_in(&self.endpoint, key);
    }

    pub fn describe(&self) -> Value {
        let current = self.current().clone();
        let lapsed = self.lapsed.lock().unwrap_or_else(PoisonError::into_inner).clone();
        json!({
            "name": current.as_ref().map(|account| &account.name),
            "byBrowser": current.is_some_and(|account| account.renewal.is_some()),
            // Only worth saying as long as nobody is logged in.
            "lapsed": lapsed,
        })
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
        let account = Account { name: person.name.clone(), key: key.into(), renewal: None };
        // The last choice counts, whatever the browser still brings.
        self.cancel();
        self.keep(engine, account)?;
        Ok(json!({ "name": person.name, "canWrite": person.can_write }))
    }

    /// Needs the turn. What had stopped because of the login goes on.
    fn keep(&self, engine: &Engine, account: Account) -> Result<(), Failure> {
        save(&self.target, &self.brief, &account)?;
        let old = self.current().replace(account);
        *self.lapsed.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.introduce(engine);
        // Nobody needs the keys of an earlier login any more. A renewal has used them up.
        let secret = |account: &Account| account.renewal.as_ref().map(|it| it.secret.clone());
        let is_renewal = old.as_ref().is_some_and(Account::is_due);
        if let Some(old) = old.as_ref().and_then(secret).filter(|_| !is_renewal) {
            self.revoke(old);
        }
        for info in engine.list().unwrap_or_default() {
            let waits = info.error.as_ref().is_some_and(|error| {
                matches!(error.kind, ErrorKind::LoginNeeded | ErrorKind::LoginRefused)
            });
            if info.status == Status::Failed && waits {
                // The person can still do it with the button.
                let _ = engine.enqueue(info.id);
            }
        }
        Ok(())
    }

    /// Returns the page of the site on which the person agrees. `signed_in` tells how it went.
    /// An earlier try that is still going on ends.
    pub async fn begin(self: &Arc<Self>, folder: PathBuf) -> Result<String, Failure> {
        if !is_the_site(&self.endpoint) {
            return Err(failure("login-mirror", ""));
        }
        let visit = Visit::prepare(folder).await?;
        let page = visit.page(&self.endpoint)?;
        let (tell, outcome) = watch::channel(None);
        let accounts = self.clone();
        let task = tokio::spawn(async move {
            let result = accounts.receive(visit).await.map_err(|error| error.kind);
            tell.send_replace(Some(result));
        });
        self.set_visit(Some((task.abort_handle(), outcome)));
        Ok(page)
    }

    fn set_visit(&self, new: Option<(tokio::task::AbortHandle, watch::Receiver<Outcome>)>) {
        let mut visit = self.visit.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((old, _)) = std::mem::replace(&mut *visit, new) {
            old.abort();
        }
    }

    /// Waits for the browser.
    pub async fn signed_in(&self) -> Result<Value, Failure> {
        let outcome = {
            let visit = self.visit.lock().unwrap_or_else(PoisonError::into_inner);
            visit.as_ref().map(|(_, outcome)| outcome.clone())
        };
        let mut outcome = outcome.ok_or_else(|| failure("login-declined", "nobody has asked"))?;
        let result = outcome.wait_for(Option::is_some).await.map(|result| result.clone());
        match result {
            Ok(Some(Ok(name))) => Ok(json!({ "name": name })),
            Ok(Some(Err(kind))) => Err(failure(kind, "")),
            // It was cancelled, or a newer try has taken its place.
            _ => Err(failure("login-declined", "cancelled")),
        }
    }

    pub fn cancel(&self) {
        self.set_visit(None);
    }

    async fn receive(&self, visit: Visit) -> Result<String, Failure> {
        let (code, visitor) = visit.wait().await?;
        let result = self.exchange(&visit, &code).await;
        visitor.show(result.is_ok()).await;
        result
    }

    async fn exchange(&self, visit: &Visit, code: &str) -> Result<String, Failure> {
        let engine = self.engine.get().ok_or_else(|| failure("internal", "no engine"))?;
        let keys = oauth::fetch_keys(&self.endpoint, &visit.back, code, &visit.secret).await;
        let keys = keys.map_err(|error| match error {
            LoginError::Refused => failure("login-refused", "the code was not accepted"),
            LoginError::Later(error) => error.into(),
        })?;
        if !keys.open_gated() {
            self.revoke(keys.renewal);
            return Err(failure("login-too-little", "not allowed to open gated repositories"));
        }
        let name = match oauth::name(&self.endpoint, &keys.key).await {
            Ok(name) => name,
            Err(error) => {
                self.revoke(keys.renewal);
                return Err(error.into());
            }
        };
        let _turn = self.turn.lock().await;
        let secret = keys.renewal.clone();
        let kept = self.keep(engine, account(name.clone(), keys));
        if kept.is_err() {
            self.revoke(secret);
        }
        kept.map(|()| name)
    }

    /// In the background, because nobody here depends on it.
    fn revoke(&self, secret: String) {
        let endpoint = self.endpoint.clone();
        tokio::spawn(async move {
            let _ = oauth::revoke(&endpoint, &secret).await;
        });
    }

    /// Replaces the key of a browser login in time. Does nothing for a pasted one.
    /// It goes on even if nobody waits any more: the old key is used up, and the answer with the
    /// new one must not get lost.
    pub async fn renew(self: &Arc<Self>) {
        if self.current().as_ref().is_some_and(Account::is_due) {
            let accounts = self.clone();
            let _ = tokio::spawn(async move { accounts.renew_now().await }).await;
        }
    }

    /// Waits for a change that is going on.
    pub async fn settle(&self) {
        let _turn = self.turn.lock().await;
    }

    async fn renew_now(&self) {
        let _turn = self.turn.lock().await;
        // Somebody else may have done it, or the person has logged out.
        let Some(old) = self.current().clone().filter(Account::is_due) else { return };
        let Some(Renewal { secret, .. }) = old.renewal else { return };
        match oauth::renew(&self.endpoint, &secret).await {
            Ok(keys) => {
                let new = account(old.name, keys);
                let Some(engine) = self.engine.get() else {
                    // The engine is about to start and will be told.
                    let _ = save(&self.target, &self.brief, &new);
                    *self.current() = Some(new);
                    // It may have started in this moment.
                    if let Some(engine) = self.engine.get() {
                        self.introduce(engine);
                    }
                    return;
                };
                if self.keep(engine, new.clone()).is_err() {
                    // Good until the program ends.
                    *self.current() = Some(new);
                    self.introduce(engine);
                }
            }
            Err(LoginError::Refused) => {
                let _ = erase(&self.target, &self.brief);
                *self.current() = None;
                *self.lapsed.lock().unwrap_or_else(PoisonError::into_inner) = Some(old.name);
                if let Some(engine) = self.engine.get() {
                    self.introduce(engine);
                }
            }
            // The next try is soon.
            Err(LoginError::Later(_)) => {}
        }
    }

    /// For as long as the program runs. The clock also counts while the computer sleeps.
    pub async fn stay_signed_in(self: &Arc<Self>) {
        loop {
            self.renew().await;
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    }

    /// A pasted key stays valid on the site until the person deletes it there.
    pub async fn sign_out(&self, engine: &Engine) -> Result<(), Failure> {
        self.cancel();
        let _turn = self.turn.lock().await;
        erase(&self.target, &self.brief)?;
        let old = self.current().take();
        *self.lapsed.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.introduce(engine);
        if let Some(renewal) = old.and_then(|account| account.renewal) {
            self.revoke(renewal.secret);
        }
        Ok(())
    }

    /// What stands between the person and the files of this repository, or whether the site has
    /// confirmed that they are admitted to it.
    pub async fn access(self: &Arc<Self>, repo: &Repo) -> Result<bool, &'static str> {
        if !repo.needs_login {
            return Ok(false);
        }
        if repo.link.starts_with("modelscope.cn/") || !is_the_site(&self.endpoint) {
            return Err("unsupported");
        }
        self.renew().await;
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

fn account(name: String, keys: Keys) -> Account {
    let renewal = Renewal { secret: keys.renewal, ends: now() + keys.lasts };
    Account { name, key: keys.key, renewal: Some(renewal) }
}

fn load(target: &[u16], brief: &[u16]) -> Option<Account> {
    let (name, kept) = read(target)?;
    let Some(secret) = kept.strip_prefix(RENEWAL) else {
        return Some(Account { name, key: kept, renewal: None });
    };
    // Without it a new one is fetched at once.
    let (ends, key) = read(brief)
        // It can be from the person before, if the program ended between the two.
        .filter(|(other, _)| *other == name)
        .and_then(|(_, kept)| {
            let (ends, key) = kept.split_once(':')?;
            Some((ends.parse().ok()?, key.to_owned()))
        })
        .filter(|(ends, _): &(u64, String)| *ends > now())
        .unwrap_or_default();
    Some(Account { name, key, renewal: Some(Renewal { secret: secret.into(), ends }) })
}

fn save(target: &[u16], brief: &[u16], account: &Account) -> Result<(), Failure> {
    let Some(Renewal { secret, ends }) = &account.renewal else {
        let _ = remove(brief);
        return write(target, &account.name, &account.key);
    };
    // First what cannot be fetched again.
    write(target, &account.name, &format!("{RENEWAL}{secret}"))?;
    if write(brief, &account.name, &format!("{ends}:{}", account.key)).is_err() {
        // Windows takes only short ones. An old one must not stay.
        let _ = remove(brief);
    }
    Ok(())
}

fn erase(target: &[u16], brief: &[u16]) -> Result<(), Failure> {
    remove(brief).and(remove(target))
}

fn remove(target: &[u16]) -> Result<(), Failure> {
    // SAFETY: the name ends with a zero.
    let done = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
    // SAFETY: no conditions.
    if done == 0 && unsafe { GetLastError() } != ERROR_NOT_FOUND {
        return Err(failure("not-saved", std::io::Error::last_os_error().to_string()));
    }
    Ok(())
}

/// The name and what was kept under it.
fn read(target: &[u16]) -> Option<(String, String)> {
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
        Some((String::from_utf16_lossy(&name), key?))
    }
}

fn write(target: &[u16], name: &str, content: &str) -> Result<(), Failure> {
    let (mut target, mut name) = (target.to_vec(), wide(name));
    let mut key = content.as_bytes().to_vec();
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
        let place = |what: &str| wide(&format!("Gigaraft-test-{}:{what}", std::process::id()));
        let (target, brief) = (place("site"), place("session"));
        let check = |account: &Account| {
            let saved = save(&target, &brief, account);
            saved.unwrap_or_else(|error| panic!("{}", error.detail));
            load(&target, &brief).expect("the key")
        };
        assert!(load(&target, &brief).is_none());
        let pasted = Account { name: "someone".into(), key: "hf_test".into(), renewal: None };
        let back = check(&pasted);
        assert_eq!((back.name.as_str(), back.key.as_str()), ("someone", "hf_test"));
        assert!(back.renewal.is_none() && !back.is_due());

        let login = |ends| Some(Renewal { secret: "again".into(), ends });
        let back = check(&Account { renewal: login(now() + 2 * EARLY), ..pasted.clone() });
        assert_eq!(back.key, "hf_test");
        assert!(!back.is_due());
        // It has ended while nobody was here.
        let back = check(&Account { renewal: login(now() - 1), ..pasted.clone() });
        assert_eq!((back.key.as_str(), back.is_due()), ("", true));
        assert_eq!(back.renewal.map(|renewal| renewal.secret).as_deref(), Some("again"));
        assert!(check(&pasted).renewal.is_none());
        assert!(read(&brief).is_none());
        assert!(erase(&target, &brief).is_ok());
        assert!(load(&target, &brief).is_none());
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
