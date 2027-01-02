// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Runs the real program and talks to it like the user interface does.

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use dm_test_server::{Behavior, Server};
use serde_json::{Value, json};
use tokio::io::{
    AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines, ReadHalf, WriteHalf,
};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use tokio::time::{sleep, timeout};

const MB: u64 = 1024 * 1024;

/// Stands in for ModelScope. Only one test needs it.
static OTHER_SITE: OnceLock<String> = OnceLock::new();

struct Setup {
    name: String,
    folder: PathBuf,
    service: Child,
}

impl Setup {
    fn new(name: &str) -> Self {
        Self::with_site(name, "http://127.0.0.1:9")
    }

    fn with_site(name: &str, site: &str) -> Self {
        let name = format!("dm-test-{name}-{}", std::process::id());
        let folder = std::env::temp_dir().join(&name);
        let _ = std::fs::remove_dir_all(&folder);
        let service = start_with(&name, &folder, site);
        Self { name, folder, service }
    }

    async fn connect(&self) -> Client {
        Client::connect(&self.name).await
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = self.service.kill();
        let _ = self.service.wait();
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn start(name: &str, folder: &std::path::Path) -> Child {
    start_with(name, folder, "http://127.0.0.1:9")
}

fn turned_off(folder: &std::path::Path) -> std::path::PathBuf {
    folder.join("turned-off")
}

/// `site` stands in for Hugging Face, so that no test ever talks to the real one. ModelScope may
/// follow after a line.
fn start_with(name: &str, folder: &std::path::Path, site: &str) -> Child {
    let (site, other) = match site.split_once('|') {
        Some((site, other)) => (site, other),
        None => (site, OTHER_SITE.get().map_or("http://127.0.0.1:9", |site| site)),
    };
    let mut command = Command::new(env!("CARGO_BIN_EXE_dm-service"));
    command
        .env("HF_ENDPOINT", site)
        .env("DM_CATALOG", "http://127.0.0.1:9")
        // The programs that are installed here are none of the business of a test.
        .env("DM_HOME", folder.join("home"))
        .env("DM_KEYS", name)
        .env("OLLAMA_HOST", "127.0.0.1:9")
        .env_remove("OLLAMA_MODELS")
        .env("DM_MACHINE", "T|16|32");
    command.env("MODELSCOPE_ENDPOINT", other);
    // No test may ever turn this computer off.
    command.env("DM_REHEARSAL", turned_off(folder));
    command.args(["--pipe", name, "--data"]).arg(folder).stdin(Stdio::null()).spawn().unwrap()
}

struct Client {
    lines: Lines<BufReader<ReadHalf<NamedPipeClient>>>,
    writer: WriteHalf<NamedPipeClient>,
    next: u64,
    downloads: Vec<Value>,
    updates: usize,
}

impl Client {
    async fn connect(name: &str) -> Self {
        let path = format!(r"\\.\pipe\{name}");
        for _ in 0..200 {
            if let Ok(pipe) = ClientOptions::new().open(&path) {
                let (reader, writer) = tokio::io::split(pipe);
                let lines = BufReader::new(reader).lines();
                return Self { lines, writer, next: 0, downloads: vec![], updates: 0 };
            }
            sleep(Duration::from_millis(50)).await;
        }
        panic!("the service does not answer");
    }

    async fn greeted(name: &str) -> Self {
        let mut client = Self::connect(name).await;
        client.ask(json!({ "action": "hello", "protocol": 15 })).await["result"]
            .as_object()
            .expect("not welcome");
        client
    }

    async fn receive(&mut self) -> Option<Value> {
        let line = timeout(Duration::from_secs(20), self.lines.next_line()).await;
        let line = line.expect("no message").ok()??;
        let message: Value = serde_json::from_str(&line).unwrap();
        if let Some(changed) = message["changed"].as_array() {
            self.updates += 1;
            let removed = message["removed"].as_array().unwrap();
            self.downloads.retain(|old| {
                !removed.contains(&old["id"]) && !changed.iter().any(|new| new["id"] == old["id"])
            });
            self.downloads.extend(changed.iter().cloned());
        }
        Some(message)
    }

    async fn ask(&mut self, mut request: Value) -> Value {
        self.next += 1;
        request["id"] = self.next.into();
        self.writer.write_all(format!("{request}\n").as_bytes()).await.unwrap();
        loop {
            let message = self.receive().await.expect("the service is gone");
            if message["id"] == self.next && message.get("changed").is_none() {
                return message;
            }
        }
    }

    /// Waits until the only model of the library is like this.
    async fn model(&mut self, condition: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..200 {
            let models = self.ask(json!({ "action": "library" })).await["result"].clone();
            if models.get(0).is_some_and(&condition) {
                return models[0].clone();
            }
            sleep(Duration::from_millis(50)).await;
        }
        panic!("the model does not get there");
    }

    async fn until(&mut self, id: &Value, condition: impl Fn(&Value) -> bool) -> Value {
        loop {
            if let Some(found) = self.downloads.iter().find(|d| d["id"] == *id && condition(d)) {
                return found.clone();
            }
            self.receive().await.expect("the service is gone");
        }
    }
}

#[tokio::test]
async fn downloads_pauses_and_outlives_the_window() {
    let mut behavior = Behavior::new(61, 8 * MB);
    behavior.bytes_per_second = Some(MB);
    let content = behavior.content;
    let server = Server::start(behavior);
    let setup = Setup::new("window");
    let mut client = Client::greeted(&setup.name).await;
    let url = format!("{}?token=secret", server.url("model.bin"));
    let add = json!({ "action": "add", "url": url, "folder": setup.folder });
    let id = client.ask(add.clone()).await["result"]["download"].clone();
    let running = client.until(&id, |d| d["downloaded"].as_u64() > Some(MB)).await;
    assert_eq!(running["name"], "model.bin");
    assert!(running["speed"].as_u64().unwrap() > 100_000, "{running}");
    assert!(!running.to_string().contains("secret"));

    assert_eq!(client.ask(add).await["result"]["duplicate"], id);
    client.ask(json!({ "action": "pause", "download": id })).await;
    let paused = client.until(&id, |d| d["status"] == "paused").await;
    client.ask(json!({ "action": "resume", "download": id })).await;
    client.until(&id, |d| d["status"] == "downloading").await;

    // The window closes, the download goes on, and a new window sees the rest.
    drop(client);
    sleep(Duration::from_millis(500)).await;
    server.change(|b| b.bytes_per_second = None);
    let mut client = Client::greeted(&setup.name).await;
    let done = client.until(&id, |d| d["status"] == "completed").await;
    assert!(paused["downloaded"].as_u64() < done["downloaded"].as_u64());
    let file = std::fs::read(done["path"].as_str().unwrap()).unwrap();
    let mut expected = vec![0; content.len as usize];
    content.fill(0, &mut expected);
    assert!(file == expected);

    client.ask(json!({ "action": "remove", "download": id })).await;
    assert!(PathBuf::from(done["path"].as_str().unwrap()).exists());
}

#[tokio::test]
async fn quitting_keeps_the_progress_for_the_next_start() {
    let mut behavior = Behavior::new(62, 8 * MB);
    behavior.bytes_per_second = Some(MB);
    let server = Server::start(behavior);
    let mut setup = Setup::new("quit");
    let mut client = Client::greeted(&setup.name).await;
    let add = json!({ "action": "add", "url": server.url("a.bin"), "folder": setup.folder });
    let id = client.ask(add).await["result"]["download"].clone();
    client.until(&id, |d| d["downloaded"].as_u64() > Some(2 * MB)).await;
    let answer = client.ask(json!({ "action": "quit" })).await;
    assert!(answer["result"].is_object(), "{answer}");
    while client.receive().await.is_some() {}
    assert!(setup.service.wait().unwrap().success());
    let sent = server.sent();
    assert!(sent < 8 * MB);

    setup.service = start(&setup.name, &setup.folder);
    let mut client = Client::greeted(&setup.name).await;
    // The window can show where the download went on.
    let resumed = client.until(&id, |d| d["status"] == "downloading").await;
    assert!(resumed["kept"].as_u64() > Some(MB), "{resumed}");
    assert_eq!(resumed["verifiable"], false);
    server.change(|b| b.bytes_per_second = None);
    client.until(&id, |d| d["status"] == "completed").await;
    // What was on its way during the stop may be sent again, but not more.
    assert!(server.sent() < 9 * MB, "{}", server.sent());
}

#[tokio::test]
async fn explains_what_it_refuses() {
    let setup = Setup::new("refuse");
    let mut client = setup.connect().await;
    let kind = |answer: Value| answer["error"]["kind"].as_str().unwrap_or("none").to_owned();
    let folder = &setup.folder;
    let add = |url: &str| json!({ "action": "add", "url": url, "folder": folder });
    assert_eq!(kind(client.ask(add("http://127.0.0.1/a")).await), "invalid-input");
    assert_eq!(kind(client.ask(json!({ "action": "hello", "protocol": 129 })).await), "version");
    client.ask(json!({ "action": "hello", "protocol": 15 })).await;
    assert_eq!(kind(client.ask(add("not a link")).await), "invalid-input");
    assert_eq!(kind(client.ask(add("https://huggingface.co/a/b")).await), "repository");
    assert_eq!(kind(client.ask(json!({ "action": "dance" })).await), "invalid-input");
    let unknown = json!({ "action": "pause", "download": 12345 });
    assert_ne!(kind(client.ask(unknown).await), "none");

    // A second service with the same name must leave at once.
    let mut second = start(&setup.name, &setup.folder.join("other"));
    assert_eq!(second.wait().unwrap().code(), Some(3));
    // A second service with the same download list says what is wrong.
    let other = format!("{}-b", setup.name);
    let mut second = start(&other, &setup.folder);
    let mut stranger = Client::connect(&other).await;
    let answer = stranger.ask(json!({ "action": "hello", "protocol": 15 })).await;
    assert_ne!(kind(answer), "none");
    second.kill().unwrap();
    second.wait().unwrap();
}

#[tokio::test]
async fn leaves_when_nobody_needs_it_and_stays_quiet_when_nothing_happens() {
    let mut setup = Setup::new("idle");
    let mut client = Client::greeted(&setup.name).await;
    while client.updates == 0 {
        client.receive().await;
    }
    let more = timeout(Duration::from_secs(2), client.lines.next_line()).await;
    assert!(more.is_err(), "sent something without a reason: {more:?}");
    assert!(setup.service.try_wait().unwrap().is_none());
    drop(client);
    for _ in 0..150 {
        if setup.service.try_wait().unwrap().is_some() {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("still running");
}

/// A repository with one model in two parts, another precision, a picture file and a text.
fn repository(behavior: &mut Behavior) -> String {
    let (len, sha256) = (behavior.content.len, behavior.content.sha256());
    let large = |path: &str| {
        format!(
            r#"{{"rfilename":"{path}","blobId":"x","size":{len},
                "lfs":{{"sha256":"{sha256}","size":{len}}}}}"#
        )
    };
    let files = [
        large("m-Q4_K_M-00001-of-00002.gguf"),
        large("m-Q4_K_M-00002-of-00002.gguf"),
        large("m-Q8_0.gguf"),
        large("mmproj-F16.gguf"),
        r#"{"rfilename":"README.md","blobId":"3b18e512dba79e4c8300dd08aeb37f8e728b8dad","size":12}"#
            .into(),
    ]
    .join(",");
    let list =
        format!(r#"{{"sha":"c0","gated":false,"tags":["license:mit"],"siblings":[{files}]}}"#);
    behavior.pages = vec![
        ("/api/models/o/n/revision/main?blobs=true".into(), list),
        ("/o/n/resolve/c0/README.md".into(), "hello world\n".into()),
    ];
    sha256
}

#[tokio::test]
async fn offers_choices_and_downloads_one_as_a_single_entry() {
    let mut behavior = Behavior::new(63, 3 * MB);
    behavior.bytes_per_second = Some(MB);
    repository(&mut behavior);
    let server = Server::start(behavior);
    let setup = Setup::with_site("model", &server.url(""));
    let mut client = Client::greeted(&setup.name).await;
    let folder = &setup.folder.join("models");
    let look = json!({ "action": "look", "url": "https://huggingface.co/o/n", "folder": folder });

    let offer = client.ask(look.clone()).await["result"].clone();
    assert_eq!((&offer["name"], &offer["license"]), (&json!("o/n"), &json!("mit")), "{offer}");
    assert!(offer["free"].as_u64() > Some(0));
    let choices = offer["choices"].as_array().unwrap();
    assert_eq!(choices.len(), 3);
    assert_eq!((&offer["suggested"], &offer["suggestedVision"]), (&json!(1), &json!(2)));
    let choice = &choices[1];
    assert_eq!(choice["label"], "Q4_K_M");
    assert_eq!(
        (&choice["present"], &offer["files"][0]["missing"]),
        (&json!(false), &json!(3 * MB))
    );
    assert!(!folder.exists(), "looking must not create anything");

    let mut paths: Vec<_> = choice["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|at| offer["files"][at.as_u64().unwrap() as usize]["path"].clone())
        .collect();
    paths.push("README.md".into());
    let get = json!({
        "action": "get", "link": offer["link"], "folder": folder, "name": "n Q4_K_M", "paths": paths
    });
    let answer = client.ask(get.clone()).await;
    assert_eq!(answer["result"], json!({ "downloads": 3, "present": 0 }), "{answer}");

    // Three files, one row, with the full size from the beginning.
    let running = |d: &Value| d["downloaded"].as_u64() > Some(MB);
    while !client.downloads.iter().any(running) {
        client.receive().await;
    }
    assert_eq!(client.downloads.len(), 1);
    let row = client.downloads[0].clone();
    let id = row["id"].clone();
    assert_eq!((&row["name"], &row["files"]), (&json!("n Q4_K_M"), &json!(3)));
    assert_eq!(row["total"], 6 * MB + 12);
    assert_eq!((&row["verifiable"], &row["kept"]), (&json!(true), &Value::Null));
    let parts = client.ask(json!({ "action": "files", "download": id })).await["result"].clone();
    let parts = parts.as_array().unwrap();
    assert_eq!(parts[0]["name"], "m-Q4_K_M-00001-of-00002.gguf");
    assert_eq!((&parts[0]["total"], parts.len()), (&json!(3 * MB), 3));

    // Asking again continues the same downloads.
    client.ask(json!({ "action": "pause", "download": id })).await;
    client.until(&id, |d| d["status"] == "paused").await;
    // What has arrived does not need space again.
    let offer = client.ask(look.clone()).await["result"].clone();
    let missing = |at: usize| offer["files"][at]["missing"].as_u64().unwrap();
    assert!(missing(0) + missing(1) < 5 * MB, "{offer}");
    server.change(|b| b.bytes_per_second = None);
    // The small text was already complete. Two windows at once still add nothing twice.
    let mut second = Client::greeted(&setup.name).await;
    let (one, two) = tokio::join!(client.ask(get.clone()), second.ask(get.clone()));
    assert_eq!(one["result"]["downloads"], 2, "{one}");
    assert!(two["result"].is_object(), "{two}");
    drop(second);
    let done = client.until(&id, |d| d["status"] == "completed").await;
    assert_eq!((client.downloads.len(), &done["filesDone"]), (1, &json!(3)));
    let place = folder.join("o").join("n");
    for name in ["m-Q4_K_M-00001-of-00002.gguf", "m-Q4_K_M-00002-of-00002.gguf"] {
        assert_eq!(std::fs::metadata(place.join(name)).unwrap().len(), 3 * MB);
    }
    assert_eq!(std::fs::read_to_string(place.join("README.md")).unwrap(), "hello world\n");

    // Everything is there now, and the same content under another name is recognized.
    let sent = server.sent();
    assert_eq!(client.ask(get.clone()).await["result"], json!({ "downloads": 0, "present": 3 }));
    let offer = client.ask(look.clone()).await["result"].clone();
    assert_eq!(offer["choices"][1]["present"], true);
    assert_eq!(offer["choices"][0]["present"], false);
    assert!(offer["choices"][0]["elsewhere"].is_string(), "{offer}");
    assert!(server.sent() - sent < 10_000, "downloaded again");

    // A file of the user in the way is never replaced or renamed around.
    std::fs::write(place.join("m-Q8_0.gguf"), "mine").unwrap();
    let mut other = get;
    other["paths"] = json!(["m-Q8_0.gguf"]);
    assert_eq!(client.ask(other.clone()).await["error"]["kind"], "occupied");
    assert_eq!(std::fs::read_to_string(place.join("m-Q8_0.gguf")).unwrap(), "mine");

    // The right size says nothing about the version. Reading the file does.
    let mut content = std::fs::read(place.join("m-Q4_K_M-00001-of-00002.gguf")).unwrap();
    content[1_000_000] ^= 1;
    std::fs::write(place.join("m-Q8_0.gguf"), &content).unwrap();
    let offer = client.ask(look).await["result"].clone();
    let choice = &offer["choices"][0];
    assert_eq!((&choice["present"], &choice["unverified"]), (&json!(false), &json!(true)));
    assert_eq!(client.ask(other.clone()).await["error"]["kind"], "occupied");
    content[1_000_000] ^= 1;
    std::fs::write(place.join("m-Q8_0.gguf"), &content).unwrap();
    let answer = client.ask(other.clone()).await;
    assert_eq!(answer["result"], json!({ "downloads": 0, "present": 1 }), "{answer}");

    // A plain download of the same file has no checksum and must not be taken for ours.
    server.change(|b| b.bytes_per_second = Some(100_000));
    let url = "https://huggingface.co/o/n/resolve/main/mmproj-F16.gguf";
    let url = url.replace("https://huggingface.co/", &server.url(""));
    let plain = client.ask(json!({ "action": "add", "url": url, "folder": place })).await;
    client.until(&plain["result"]["download"], |d| d["downloaded"].as_u64() > Some(0)).await;
    other["paths"] = json!(["mmproj-F16.gguf"]);
    assert_eq!(client.ask(other.clone()).await["error"]["kind"], "in-list");
    let cancel = json!({ "action": "remove", "download": plain["result"]["download"] });
    client.ask(cancel).await;

    other["paths"] = json!(["../evil"]);
    assert_eq!(client.ask(other).await["error"]["kind"], "repository-changed");

    // Removing the row keeps the finished files.
    client.ask(json!({ "action": "remove", "download": id })).await;
    while !client.downloads.is_empty() {
        client.receive().await;
    }
    assert!(place.join("README.md").exists());
}

#[tokio::test]
async fn searches_and_explains_problems_with_the_site() {
    let mut behavior = Behavior::new(64, MB);
    let query = "search=k%C4%B1z+%26+x&filter=gguf&pipeline_tag=t&sort=downloads&direction=-1&limit=500\
        &expand%5B%5D=pipeline_tag&expand%5B%5D=downloads&expand%5B%5D=likes\
        &expand%5B%5D=createdAt&expand%5B%5D=tags&expand%5B%5D=gated";
    let found = r#"[{"id":"o/n","downloads":7,"likes":2,"tags":["gguf"],"gated":"auto"}]"#;
    behavior.pages = vec![(format!("/api/models?{query}"), found.into())];
    let server = Server::start(behavior);
    let setup = Setup::with_site("search", &server.url(""));
    let mut client = Client::greeted(&setup.name).await;
    let search = json!({ "action": "search", "text": " kız & x ", "gguf": true,
        "tasks": ["t"], "order": "downloads" });
    let answer = client.ask(search.clone()).await;
    let first = &answer["result"]["found"][0];
    assert_eq!((&first["repo"], &first["needsLogin"]), (&json!("o/n"), &json!(true)), "{answer}");

    // Fixed pages are answered before the refusal, so this asks for something else.
    let other = json!({ "action": "search", "text": "y", "gguf": false,
        "tasks": [], "order": "newest" });
    server.change(|b| b.refuse_with = Some(429));
    assert_eq!(client.ask(other.clone()).await["error"]["kind"], "too-many-requests");
    let look = json!({ "action": "look", "url": "o/n", "folder": setup.folder });
    server.change(|b| b.refuse_with = Some(404));
    assert_eq!(client.ask(look).await["error"]["kind"], "repository-not-found");
    server.change(|b| b.offline = true);
    assert_eq!(client.ask(other).await["error"]["kind"], "network");

    // There is no list next to the program in this test.
    let answer = client.ask(json!({ "action": "catalog" })).await;
    assert!(answer["result"]["entries"].is_array(), "{answer}");
}

#[tokio::test]
async fn keeps_the_rules_of_the_queue() {
    let mut behavior = Behavior::new(65, 4 * MB);
    behavior.bytes_per_second = Some(MB);
    let server = Server::start(behavior);
    let mut setup = Setup::new("rules");
    let mut client = Client::greeted(&setup.name).await;
    let usual = client.ask(json!({ "action": "rules" })).await["result"].clone();
    assert_eq!((&usual["maxActive"], &usual["hours"]), (&json!(3), &Value::Null), "{usual}");

    // Closed now, whatever the time is: open for one minute, half a day away.
    let now = dm_engine::local_minute();
    let from = (now + 720) % 1440;
    let hours = json!({ "from": from, "to": (from + 1) % 1440, "otherwise": null });
    let rules = json!({ "maxActive": 1, "speedLimit": 9_000_000, "hours": hours, "keepAwake": false, "notify": false });
    let set = json!({ "action": "set-rules", "rules": rules });
    assert_eq!(client.ask(set).await["result"], json!({}));
    let bad = json!({ "action": "set-rules", "rules": { "maxActive": 0 } });
    assert_eq!(client.ask(bad).await["error"]["kind"], "invalid-input");

    let add = json!({ "action": "add", "url": server.url("a.bin"), "folder": setup.folder });
    let id = client.ask(add).await["result"]["download"].clone();
    let waiting = client.until(&id, |d| d["status"] == "waiting").await;
    assert_eq!(waiting["startsAt"], from, "{waiting}");
    client.ask(json!({ "action": "quit" })).await;
    while client.receive().await.is_some() {}
    setup.service.wait().unwrap();

    setup.service = start(&setup.name, &setup.folder);
    let mut client = Client::greeted(&setup.name).await;
    assert_eq!(client.ask(json!({ "action": "rules" })).await["result"], rules);
    client.ask(json!({ "action": "hurry", "download": id })).await;
    client.until(&id, |d| d["status"] == "completed").await;
}

#[tokio::test]
async fn continues_from_another_site_with_the_same_content() {
    let mut behavior = Behavior::new(66, 6 * MB);
    behavior.bytes_per_second = Some(MB);
    let sha256 = repository(&mut behavior);
    let content = behavior.content;
    let server = Server::start(behavior);
    let mut behavior = Behavior::new(66, 6 * MB);
    behavior.etag = Some("\"different\"".into());
    let file = |path: &str, hash: &str| {
        format!(r#"{{"Path":"{path}","Sha256":"{hash}","Size":1,"Type":"blob"}}"#)
    };
    let files = [
        r#"{"Path":"folder","Type":"tree"}"#.to_owned(),
        file("m-Q8_0.gguf", &"0".repeat(64)),
        file("renamed.gguf", &sha256),
    ];
    behavior.pages = vec![(
        "/api/v1/models/o/n/repo/files?Recursive=true".into(),
        format!(r#"{{"Code":200,"Data":{{"Files":[{}]}}}}"#, files.join(",")),
    )];
    let other = Server::start(behavior);
    OTHER_SITE.set(other.url("").trim_end_matches('/').into()).unwrap();

    let setup = Setup::with_site("elsewhere", &server.url(""));
    let mut client = Client::greeted(&setup.name).await;
    let get = json!({
        "action": "get", "link": "o/n", "folder": setup.folder, "name": "n", "paths": ["m-Q8_0.gguf"]
    });
    assert_eq!(client.ask(get).await["result"]["downloads"], 1);
    while !client.downloads.iter().any(|d| d["downloaded"].as_u64() > Some(2 * MB)) {
        client.receive().await;
    }
    let row = client.downloads[0].clone();
    assert_eq!(row["canSwitch"], true);
    server.change(|b| b.offline = true);
    let found = client.ask(json!({ "action": "elsewhere", "download": row["id"] })).await;
    let found = &found["result"];
    assert_eq!(
        (&found["site"], &found["files"], &found["missing"]),
        (&json!("ModelScope"), &json!(1), &json!(0))
    );
    assert!(found["kept"].as_u64() > Some(2 * MB), "{found}");
    assert_eq!(other.sent(), 0, "only asked so far");

    client.ask(json!({ "action": "switch", "download": row["id"], "site": "ModelScope" })).await;
    let done = client.until(&row["id"], |d| d["status"] == "completed").await;
    let mut expected = vec![0; content.len as usize];
    content.fill(0, &mut expected);
    assert!(std::fs::read(done["path"].as_str().unwrap()).unwrap() == expected);
    assert!(other.sent() < 5 * MB, "{}", other.sent());
}

#[tokio::test]
async fn turns_the_computer_off_after_the_last_download() {
    let mut behavior = Behavior::new(67, 4 * MB);
    behavior.bytes_per_second = Some(2 * MB);
    let server = Server::start(behavior);
    let setup = Setup::new("ending");
    let mut client = Client::greeted(&setup.name).await;
    for name in ["a.bin", "b.bin"] {
        let add = json!({ "action": "add", "url": server.url(name), "folder": setup.folder });
        let id = client.ask(add).await["result"]["download"].clone();
        client.ask(json!({ "action": "turn-off", "wanted": true })).await;
        while client.receive().await.unwrap()["secondsLeft"].is_null() {}
        let done = client.downloads.iter().find(|d| d["id"] == id).unwrap();
        assert_eq!(done["status"], "completed");
        if name == "a.bin" {
            client.ask(json!({ "action": "turn-off", "wanted": false })).await;
            tokio::time::sleep(Duration::from_secs(4)).await;
            assert!(!turned_off(&setup.folder).exists(), "the user changed their mind");
        }
    }
    // Also without a window.
    drop(client);
    for _ in 0..100 {
        if turned_off(&setup.folder).exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("nothing happened");
}

#[tokio::test]
async fn finds_and_downloads_models_on_the_other_site() {
    let mut behavior = Behavior::new(70, 2 * MB);
    let (len, sha256) = (behavior.content.len, behavior.content.sha256());
    let file = |path: &str, revision: &str, date: u32| {
        json!({ "Path": path, "Size": len, "Sha256": sha256, "Revision": revision,
                "CommittedDate": date, "Type": "blob" })
    };
    let folder = json!({ "Path": "x", "Size": 0, "Sha256": "", "Revision": "", "Type": "tree" });
    let files = [folder, file("x/m-Q4_K_M.gguf", "r1", 1), file("x/m-Q8_0.gguf", "r2", 2)];
    let about = json!({ "id": "o/n", "downloads": 9, "likes": 2, "license": "mit",
                        "tasks": ["text-generation"], "tags": ["library:gguf"],
                        "created_at": "2026-12-04T02:21:44Z" });
    let pages = (1..=4).map(|page| {
        let models = if page == 1 { json!([about]) } else { json!([]) };
        let query =
            format!("search=n&filter.library=gguf&sort=downloads&page_size=50&page_number={page}");
        let answer = json!({ "data": { "models": models, "total_count": 1 } });
        (format!("/openapi/v1/models?{query}"), answer.to_string())
    });
    behavior.pages = pages
        .chain([
            (
                "/api/v1/models/o/n/repo/files?Recursive=true".into(),
                json!({ "Data": { "Files": files } }).to_string(),
            ),
            ("/openapi/v1/models/o/n".into(), json!({ "data": about }).to_string()),
        ])
        .collect();
    // Only the version of the file itself can be downloaded.
    behavior.gone = Some("/resolve/master/".into());
    let server = Server::start(behavior);
    let setup = Setup::with_site("other-site", &format!("http://127.0.0.1:9|{}", server.url("")));
    let mut client = Client::greeted(&setup.name).await;
    let wish = json!({ "action": "search", "site": "modelscope", "text": "n", "gguf": true,
                       "tasks": [], "order": "downloads" });
    let answer = client.ask(wish).await["result"].clone();
    let found = &answer["found"][0];
    assert_eq!((&found["repo"], &found["link"]), (&json!("o/n"), &json!("modelscope.cn/o/n")));
    assert_eq!((&answer["more"], &found["gguf"]), (&json!(false), &json!(true)), "{answer}");

    let sizes = json!({ "action": "sizes", "repos": ["modelscope.cn/o/n"] });
    let size = client.ask(sizes).await["result"]["found"]["modelscope.cn/o/n"].clone();
    assert_eq!(size, json!({ "size": len, "label": "Q4_K_M", "fit": "card" }));

    let folder = setup.folder.join("models");
    let url = "https://modelscope.cn/models/o/n";
    let look = json!({ "action": "look", "url": url, "folder": folder });
    let offer = client.ask(look.clone()).await["result"].clone();
    assert_eq!((&offer["name"], &offer["license"]), (&json!("o/n"), &json!("mit")), "{offer}");
    let get = json!({ "action": "get", "link": offer["link"], "folder": folder, "name": "n",
                      "paths": ["x/m-Q4_K_M.gguf"] });
    assert_eq!(client.ask(get).await["result"]["downloads"], 1);
    while !client.downloads.iter().any(|d| d["status"] == "completed") {
        client.receive().await;
    }
    let offer = client.ask(look).await["result"].clone();
    assert_eq!(offer["choices"][0]["present"], true, "{offer}");
    let library = client.ask(json!({ "action": "library" })).await["result"].clone();
    assert_eq!((&library[0]["repo"], &library[0]["files"]), (&json!("o/n"), &json!(1)));
}

#[tokio::test]
async fn a_download_keeps_its_version() {
    let commit = "0123456789abcdef0123456789abcdef01234567";
    // First the newest version is another one, then the chosen version is deleted.
    for (name, gone) in [("replaced", "/resolve/main/"), ("deleted", commit)] {
        let mut behavior = Behavior::new(69, 3 * MB);
        repository(&mut behavior);
        behavior.pages[0].1 = behavior.pages[0].1.replace("\"c0\"", &format!("\"{commit}\""));
        behavior.gone = Some(gone.into());
        let content = behavior.content;
        let server = Server::start(behavior);
        let setup = Setup::with_site(name, &server.url(""));
        let mut client = Client::greeted(&setup.name).await;
        let folder = setup.folder.join("models");
        let get = json!({ "action": "get", "link": "o/n/tree/main", "folder": folder, "name": "n",
                          "paths": ["m-Q8_0.gguf"] });
        assert_eq!(client.ask(get).await["result"]["downloads"], 1);
        while !client.downloads.iter().any(|d| d["status"] == "completed") {
            client.receive().await;
        }
        let arrived = std::fs::metadata(folder.join("o").join("n").join("m-Q8_0.gguf")).unwrap();
        assert_eq!(arrived.len(), content.len, "{name}");
    }
}

#[tokio::test]
async fn downloads_the_version_that_was_chosen() {
    let chosen = "0123456789abcdef0123456789abcdef01234567";
    let mut behavior = Behavior::new(71, 2 * MB);
    repository(&mut behavior);
    let (address, list) = behavior.pages[0].clone();
    // The publisher renames the file while the person is still looking at the old list.
    let old = (
        address.replace("/main", &format!("/{chosen}")),
        list.replace("\"c0\"", &format!("\"{chosen}\"")),
    );
    behavior.pages[0].1 = list.replace("m-Q8_0.gguf", "new-Q8_0.gguf");
    behavior.pages.push(old);
    let server = Server::start(behavior);
    let setup = Setup::with_site("chosen", &server.url(""));
    let mut client = Client::greeted(&setup.name).await;
    let get = |commit: Value| {
        json!({ "action": "get", "link": "o/n/tree/main", "commit": commit, "name": "n",
                "folder": setup.folder.join("models"), "paths": ["m-Q8_0.gguf"] })
    };
    assert_eq!(client.ask(get(Value::Null)).await["error"]["kind"], "repository-changed");
    assert_eq!(client.ask(get(json!(chosen))).await["result"]["downloads"], 1);
    // It is still the library's model of the newest version, which has an update now.
    let model = client.model(|model| model["repo"] == "o/n").await;
    assert_eq!(model["files"], 1);
}

#[tokio::test]
async fn shares_models_with_other_programs() {
    let mut behavior = Behavior::new(72, 12 * MB);
    repository(&mut behavior);
    // The list says 12 bytes, but nobody downloads this file here.
    behavior.pages[1].1 = "Put `m-Q8_0.gguf` into `ComfyUI/models/unet/`.".into();
    let content = behavior.content;
    let server = Server::start(behavior);
    let setup = Setup::with_site("apps", &server.url(""));
    let mut client = Client::greeted(&setup.name).await;
    let (home, models) = (setup.folder.join("home"), setup.folder.join("models"));
    let theirs = home.join(".lmstudio").join("models");
    let ours = models.join("o").join("n").join("m-Q8_0.gguf");

    // LM Studio has the file already, and another one that only looks like a part of the model.
    let there = theirs.join("somebody").join("m");
    std::fs::create_dir_all(&there).unwrap();
    let mut bytes = vec![0; content.len as usize];
    std::fs::write(there.join("wrong.gguf"), &bytes).unwrap();
    content.fill(0, &mut bytes);
    std::fs::write(there.join("right.gguf"), &bytes).unwrap();
    let look = json!({ "action": "look", "url": "o/n", "folder": models });
    let offer = client.ask(look.clone()).await["result"].clone();
    assert_eq!(offer["files"][2]["elsewhere"], true, "{offer}");
    let get = |paths: &[&str]| {
        json!({ "action": "get", "link": "o/n/tree/main", "name": "n", "folder": models,
                "paths": paths, "reuse": true })
    };
    // Only one of the two is tried, and if it is the wrong one, the file is downloaded.
    std::fs::remove_file(there.join("wrong.gguf")).unwrap();
    sleep(Duration::from_millis(100)).await;
    let setup_other = Setup::with_site("apps-right", &server.url(""));
    let right = setup_other.folder.join("home").join(".lmstudio").join("models").join("x");
    std::fs::create_dir_all(&right).unwrap();
    std::fs::write(right.join("right.gguf"), &bytes).unwrap();
    let sent = server.sent();
    let mut other = Client::greeted(&setup_other.name).await;
    let other_models = setup_other.folder.join("models");
    let mut request = get(&["m-Q8_0.gguf"]);
    request["folder"] = json!(other_models);
    let answer = other.ask(request).await["result"].clone();
    assert_eq!((&answer["downloads"], &answer["present"]), (&json!(0), &json!(1)), "{answer}");
    assert_eq!(server.sent(), sent, "nothing has to be downloaded");
    let model = other.model(|model| model["files"] == 1).await;
    assert_eq!((&model["unchecked"], &model["missing"]), (&json!(0), &json!(0)), "{model}");

    // Here the list of other files is from before, so it is downloaded or reused, but right.
    client.ask(get(&["m-Q8_0.gguf"])).await;
    let model = client.model(|m| m["arriving"] == 0 && m["unchecked"] == 0).await;
    assert!(std::fs::read(&ours).unwrap() == bytes);

    // To LM Studio, twice.
    let id = model["id"].clone();
    let to =
        |app: &str, kind: Value| json!({ "action": "use", "model": id, "app": app, "kinds": kind });
    assert_eq!(client.ask(to("lmstudio", json!({}))).await["result"]["fresh"], 1);
    assert!(std::fs::read(theirs.join("o").join("n").join("m-Q8_0.gguf")).unwrap() == bytes);
    assert_eq!(client.ask(to("lmstudio", json!({}))).await["result"]["fresh"], 0);
    // To ComfyUI, whose folder and the kind of the model only the person knows.
    assert_eq!(client.ask(to("comfyui", json!({}))).await["error"]["kind"], "no-comfyui");
    let comfy = setup.folder.join("portable").join("ComfyUI").join("models");
    for kind in ["vae", "loras"] {
        std::fs::create_dir_all(comfy.join(kind)).unwrap();
    }
    let places = json!({ "comfyui": setup.folder.join("portable"), "folders": [] });
    client.ask(json!({ "action": "set-places", "places": places })).await;
    let places = client.ask(json!({ "action": "places" })).await["result"].clone();
    assert_eq!((&places["comfyui"], &places["lmstudio"]), (&json!(comfy), &json!(theirs)));
    assert_eq!(client.ask(to("comfyui", json!({}))).await["error"]["kind"], "which-kind");
    // The page of the model knows it too.
    let kinds = client.ask(json!({ "action": "kinds", "model": id })).await;
    assert_eq!(kinds["result"], json!({ "m-Q8_0.gguf": "diffusion_models" }), "{kinds}");
    assert_eq!(
        client.ask(to("comfyui", json!({ "m-Q8_0.gguf": "loras" }))).await["result"]["fresh"],
        1
    );
    assert!(comfy.join("loras").join("m-Q8_0.gguf").exists());
    assert_eq!(client.ask(to("ollama", json!({}))).await["error"]["kind"], "no-ollama");

    // Deleting: the person has to know that the space stays in use.
    let paths = client.ask(json!({ "action": "paths", "model": id })).await["result"].clone();
    assert_eq!((&paths["paths"], &paths["shared"]), (&json!([ours]), &json!(true)), "{paths}");
}

#[tokio::test]
async fn updates_what_the_publisher_has_replaced() {
    let mut behavior = Behavior::new(73, 2 * MB);
    repository(&mut behavior);
    let server = Server::start(behavior);
    let setup = Setup::with_site("update", &server.url(""));
    let mut client = Client::greeted(&setup.name).await;
    let models = setup.folder.join("models");
    let get = json!({ "action": "get", "link": "o/n/tree/main", "name": "n", "folder": models,
                      "paths": ["m-Q8_0.gguf", "README.md"] });
    client.ask(get).await;
    let all = |model: &Value| model["files"] == 2 && model["arriving"] == 0;
    let id = client.model(all).await["id"].clone();
    let order = |action: &str| json!({ "action": action, "model": id });
    assert_eq!(client.ask(order("newer")).await["result"], Value::Null);

    // Another description is not another model.
    let readme = "3b18e512dba79e4c8300dd08aeb37f8e728b8dad";
    server.change(|b| {
        b.pages[0].1 = b.pages[0].1.replace(readme, &"0".repeat(40)).replace("\"c0", "\"c1");
    });
    assert_eq!(client.ask(order("newer")).await["result"], Value::Null);

    let old = std::fs::read(models.join("o").join("n").join("m-Q8_0.gguf")).unwrap();
    server.change(|b| {
        let before = b.content.sha256();
        b.content.seed += 1;
        b.pages[0].1 =
            b.pages[0].1.replace(&before, &b.content.sha256()).replace(&"0".repeat(40), readme);
    });
    let newer = client.ask(order("newer")).await["result"].clone();
    assert_eq!(newer, json!({ "files": 1, "size": 2 * MB }));
    assert_eq!(client.model(|_| true).await["newer"], newer);
    let answer = client.ask(order("update")).await["result"].clone();
    assert_eq!((&answer["downloads"], &answer["aside"]), (&json!(1), &json!(1)), "{answer}");
    let model = client.model(all).await;
    assert_eq!((&model["newer"], &model["aside"]), (&Value::Null, &json!(2 * MB)), "{model}");
    // A folder can have such a name too, but it is not ours.
    std::fs::create_dir(models.join("o").join("n").join("README.md.old")).unwrap();
    let aside = client.ask(json!({ "action": "paths", "model": id, "aside": true })).await;
    assert_eq!(aside["result"]["paths"].as_array().unwrap().len(), 1, "{aside}");
    let aside = aside["result"]["paths"][0].as_str().unwrap().to_owned();
    assert!(aside.ends_with(".old") && std::fs::read(aside).unwrap() == old);

    // With other file names only the person can choose, and nothing is touched.
    server.change(|b| {
        b.pages[0].1 = b.pages[0].1.replace("m-Q8_0.gguf", "m-Q8_0-00001-of-00001.gguf");
    });
    assert_eq!(client.ask(order("update")).await["error"]["kind"], "rearranged");
    assert!(models.join("o").join("n").join("m-Q8_0.gguf").exists());
}

#[tokio::test]
async fn tells_about_the_card() {
    let setup = Setup::new("card");
    let mut client = Client::greeted(&setup.name).await;
    let cards = client.ask(json!({ "action": "cards" })).await["result"]["cards"].clone();
    assert_eq!((&cards[0]["name"], &cards[0]["memory"]), (&json!("T"), &json!(16u64 << 30)));
    assert_eq!((&cards[0]["live"]["load"], &cards[1]), (&Value::Null, &Value::Null));
}

#[tokio::test]
async fn keeps_a_library_and_repairs_it() {
    let mut behavior = Behavior::new(66, 3 * MB);
    repository(&mut behavior);
    let server = Server::start(behavior);
    let mut setup = Setup::with_site("library", &server.url(""));
    let mut client = Client::greeted(&setup.name).await;
    let folder = setup.folder.join("models");
    let paths = ["m-Q4_K_M-00001-of-00002.gguf", "m-Q4_K_M-00002-of-00002.gguf", "README.md"];
    let get = json!({
        "action": "get", "link": "o/n/tree/main", "folder": folder, "name": "n", "paths": paths
    });
    assert_eq!(client.ask(get.clone()).await["result"]["downloads"], 3);
    while !client.downloads.iter().any(|d| d["status"] == "completed") {
        client.receive().await;
    }
    let library = json!({ "action": "library" });
    let good = |model: &Value| {
        ["missing", "damaged", "unchecked", "arriving"].iter().all(|state| model[state] == 0)
    };
    let model = client.model(good).await;
    assert_eq!((&model["repo"], &model["files"]), (&json!("o/n"), &json!(3)), "{model}");
    assert_eq!((&model["size"], &model["check"]), (&json!(6 * MB + 12), &Value::Null));
    let id = model["id"].clone();
    let order = |action: &str| json!({ "action": action, "model": id });

    // The list of downloads is something else.
    let row = client.downloads[0]["id"].clone();
    client.ask(json!({ "action": "remove", "download": row })).await;
    assert!(good(&client.ask(library.clone()).await["result"][0]));
    assert_eq!(client.ask(get).await["result"], json!({ "downloads": 0, "present": 3 }));

    // One changed byte: first nobody knows, then the check finds it, without the internet.
    server.change(|b| b.offline = true);
    let place = folder.join("o").join("n");
    let (first, second) = (place.join(paths[0]), place.join(paths[1]));
    let mut content = std::fs::read(&first).unwrap();
    content[1_000_000] ^= 1;
    std::fs::write(&first, &content).unwrap();
    std::fs::remove_file(&second).unwrap();
    let model = client.ask(library.clone()).await["result"][0].clone();
    assert_eq!((&model["unchecked"], &model["missing"]), (&json!(1), &json!(1)), "{model}");
    client.ask(order("check")).await;
    let model = client.model(|m| m["check"].is_null() && m["damaged"] == 1).await;
    assert_eq!((&model["unchecked"], &model["toRepair"]), (&json!(0), &json!(6 * MB)), "{model}");
    let files = client.ask(order("library-files")).await["result"].clone();
    let conditions: Vec<_> = (0..3).map(|at| files[at]["condition"].as_str().unwrap()).collect();
    assert_eq!(conditions, ["damaged", "missing", "good"]);

    // Without the site nothing may be renamed.
    assert_eq!(client.ask(order("repair")).await["error"]["kind"], "network");
    assert!(first.exists());
    server.change(|b| b.offline = false);
    let sent = server.sent();
    let answer = client.ask(order("repair")).await;
    assert_eq!(answer["result"], json!({ "downloads": 2, "present": 0, "aside": 1 }), "{answer}");
    let model = client.model(good).await;
    assert_eq!(model["toRepair"], 0);
    assert!(server.sent() - sent < 7 * MB, "more than what was broken");
    let aside = place.join(format!("{}.damaged", paths[0]));
    assert!(std::fs::read(aside).unwrap() == content);

    // The publisher has another version now, which must not be mixed with this one. The site
    // still has the old one.
    std::fs::remove_file(&second).unwrap();
    server.change(|b| {
        let old = b.pages[0].1.clone();
        b.pages[0].1 = old.replace("sha256\":\"", "sha256\":\"00").replace("\"c0", "\"c1");
        b.pages.push(("/api/models/o/n/revision/c0?blobs=true".into(), old));
    });
    let answer = client.ask(order("repair")).await;
    assert_eq!(answer["result"], json!({ "downloads": 1, "present": 0, "aside": 0 }), "{answer}");
    let model = client.model(good).await;
    assert_eq!(model["link"], "o/n/tree/main");

    // And now it does not.
    std::fs::remove_file(&second).unwrap();
    server.change(|b| {
        b.pages.pop();
    });
    assert_eq!(client.ask(order("repair")).await["error"]["kind"], "version-gone");

    // What the user cancels is not missing.
    server.change(|b| {
        b.pages[0].1 = b.pages[0].1.replace("sha256\":\"00", "sha256\":\"");
        b.bytes_per_second = Some(1000);
    });
    let more = json!({
        "action": "get", "link": "o/n/tree/main", "folder": folder, "name": "n",
        "paths": ["m-Q8_0.gguf"]
    });
    client.ask(more).await;
    let model = client.model(|m| m["arriving"] == 1).await;
    assert_eq!((&model["files"], &model["missing"]), (&json!(4), &json!(1)), "{model}");
    let running = client.downloads.iter().find(|d| d["status"] != "completed");
    let running = running.expect("the new download")["id"].clone();
    client.ask(json!({ "action": "remove", "download": running })).await;
    let model = client.model(|m| m["arriving"] == 0).await;
    assert_eq!((&model["files"], &model["missing"]), (&json!(3), &json!(1)), "{model}");

    // Everything is still known after a restart. Without our file it comes from the downloads,
    // but nobody knows what happened to those files since.
    client.ask(json!({ "action": "quit" })).await;
    while client.receive().await.is_some() {}
    setup.service.wait().unwrap();
    setup.service = start_with(&setup.name, &setup.folder, &server.url(""));
    let mut client = Client::greeted(&setup.name).await;
    let model = client.ask(library.clone()).await["result"][0].clone();
    assert_eq!((&model["id"], &model["missing"]), (&id, &json!(1)), "{model}");
    client.ask(json!({ "action": "quit" })).await;
    while client.receive().await.is_some() {}
    setup.service.wait().unwrap();
    for name in ["library.json", "library.copy.json"] {
        std::fs::remove_file(setup.folder.join(name)).unwrap();
    }
    setup.service = start_with(&setup.name, &setup.folder, &server.url(""));
    let mut client = Client::greeted(&setup.name).await;
    let model = client.ask(library.clone()).await["result"][0].clone();
    assert_eq!((&model["repo"], &model["files"]), (&json!("o/n"), &json!(2)), "{model}");
    assert_eq!((&model["unchecked"], &model["missing"]), (&json!(1), &json!(1)), "{model}");

    // Off the list, but the files stay.
    client.ask(json!({ "action": "forget", "model": model["id"] })).await;
    assert_eq!(client.ask(library).await["result"], json!([]));
    assert!(first.exists());
}

#[tokio::test]
async fn tells_sizes_and_what_fits() {
    let model = |task: &str, files: &[(&str, u64)]| {
        let files: Vec<_> = files
            .iter()
            .map(|(path, gigabytes)| {
                let size = gigabytes * 1_000_000_000;
                json!({ "rfilename": path, "blobId": "x", "size": size,
                        "lfs": { "sha256": "0", "size": size } })
            })
            .collect();
        json!({ "sha": "c0", "gated": false, "pipeline_tag": task, "siblings": files }).to_string()
    };
    let page =
        |name: &str, body: String| (format!("/api/models/o/{name}/revision/main?blobs=true"), body);
    let quants = [("m-Q8_0.gguf", 29), ("m-Q4_K_M.gguf", 17), ("m-Q3_K_M.gguf", 9)];
    let mut behavior = Behavior::new(68, MB);
    behavior.pages = vec![
        page("fits", model("text-generation", &quants[1..])),
        page("picture", model("text-to-image", &quants)),
        page("huge", model("text-generation", &[("m-Q4_K_M.gguf", 400), ("m-Q2_K.gguf", 1)])),
        page("two", model("text-generation", &[("a-Q4_K_M.gguf", 3), ("b-Q4_K_M.gguf", 5)])),
        page("plain", model("text-generation", &[("model.safetensors", 7), ("x.json", 1)])),
        // The only small one is another model.
        page(
            "odd",
            model(
                "text-generation",
                &[quants[0], quants[1], ("x-Q3_K_M.gguf", 2), ("m-Q2_K.gguf", 7)],
            ),
        ),
    ];
    let server = Server::start(behavior);
    let mut setup = Setup::with_site("sizes", &server.url(""));
    let mut client = Client::greeted(&setup.name).await;
    let repos = ["o/fits", "o/picture", "o/huge", "o/two", "o/plain", "o/odd"];
    let answer = client.ask(json!({ "action": "sizes", "repos": repos })).await["result"].clone();
    let gigabytes = |number: u64| number * 1_000_000_000;
    // The tests pretend to be a computer with a card of 16 GB, so the usual choice has no room.
    assert_eq!(
        answer["found"],
        json!({
            "o/fits": { "size": gigabytes(9), "label": "Q3_K_M", "fit": "card" },
            "o/picture": { "size": gigabytes(17), "label": "Q4_K_M" },
            "o/huge": { "size": gigabytes(400), "label": "Q4_K_M", "fit": "no" },
            "o/two": { "size": gigabytes(3), "largest": gigabytes(5) },
            "o/plain": { "size": gigabytes(8) },
            "o/odd": { "size": gigabytes(17), "label": "Q4_K_M", "fit": "memory" },
        })
    );
    assert_eq!((&answer["wait"], &answer["machine"]["card"]["name"]), (&json!(null), &json!("T")));

    // The second time nobody is asked. What cannot be read is left out.
    server.change(|b| b.offline = true);
    let answer = client.ask(json!({ "action": "sizes", "repos": ["o/fits", "o/new"] })).await;
    let found = answer["result"]["found"].as_object().unwrap();
    assert_eq!(found.keys().collect::<Vec<_>>(), ["o/fits"]);

    // Not even after a restart.
    client.ask(json!({ "action": "quit" })).await;
    while client.receive().await.is_some() {}
    setup.service.wait().unwrap();
    setup.service = start_with(&setup.name, &setup.folder, &server.url(""));
    let mut client = Client::greeted(&setup.name).await;
    let answer = client.ask(json!({ "action": "sizes", "repos": repos })).await["result"].clone();
    assert_eq!(answer["found"].as_object().unwrap().len(), 6);

    server.change(|b| b.offline = false);
    let offer =
        client.ask(json!({ "action": "look", "url": "o/fits", "folder": setup.folder })).await;
    let fits: Vec<_> =
        offer["result"]["choices"].as_array().unwrap().iter().map(|c| &c["fit"]).collect();
    assert_eq!(fits, ["card", "memory"]);
}

#[tokio::test]
async fn downloads_models_that_need_a_login() {
    let mut behavior = Behavior::new(74, MB);
    repository(&mut behavior);
    behavior.pages[0].1 = behavior.pages[0].1.replace("\"gated\":false", "\"gated\":\"manual\"");
    behavior.gate = Some(("hf_right".into(), false));
    let about = |gated: bool| {
        format!(
            r#"{{"name":"someone","auth":{{"accessToken":{{"role":"fineGrained",
                "fineGrained":{{"canReadGatedRepos":{gated}}}}}}}}}"#
        )
    };
    behavior.private_pages = vec![("/api/whoami-v2".into(), "hf_right".into(), about(true))];
    behavior.private_pages.push(("/api/whoami-v2".into(), "hf_little".into(), about(false)));
    let server = Server::start(behavior);
    let setup = Setup::with_site("login", &server.url(""));
    let mut client = Client::greeted(&setup.name).await;
    let models = setup.folder.join("models");
    let look = json!({ "action": "look", "url": "o/n", "folder": models });
    let offer = client.ask(look.clone()).await["result"].clone();
    assert_eq!((&offer["obstacle"], &offer["byHand"]), (&json!("login-needed"), &json!(true)));

    let get = json!({ "action": "get", "link": "o/n/tree/main", "name": "n", "folder": models,
                      "paths": ["m-Q8_0.gguf"] });
    client.ask(get).await;
    while client.downloads.is_empty() {
        client.ask(json!({ "action": "account" })).await;
        sleep(Duration::from_millis(50)).await;
    }
    let id = client.downloads[0]["id"].clone();
    client.until(&id, |download| download["error"] == "login-needed").await;

    let key = |key: &str| json!({ "action": "sign-in", "key": key });
    assert_eq!(client.ask(key("hf_wrong")).await["error"]["kind"], "login-refused");
    assert_eq!(client.ask(key("two words")).await["error"]["kind"], "login-refused");
    assert_eq!(client.ask(key("hf_little")).await["error"]["kind"], "login-too-little");
    assert_eq!(client.ask(json!({ "action": "account" })).await["result"]["name"], Value::Null);
    assert_eq!(client.ask(key(" hf_right\n")).await["result"]["name"], "someone");
    // It goes on by itself, but the owner has not said yes.
    client.until(&id, |download| download["error"] == "not-admitted").await;
    assert_eq!(client.ask(look.clone()).await["result"]["obstacle"], "not-admitted");

    server.change(|b| b.gate = Some(("hf_right".into(), true)));
    let offer = client.ask(look.clone()).await["result"].clone();
    assert_eq!((&offer["obstacle"], &offer["admitted"]), (&Value::Null, &json!(true)));
    client.ask(json!({ "action": "resume", "download": id })).await;
    client.until(&id, |download| download["status"] == "completed").await;

    // The key is in no file of the program.
    for entry in std::fs::read_dir(&setup.folder).unwrap().flatten() {
        let text = std::fs::read(entry.path()).unwrap_or_default();
        assert!(!text.windows(8).any(|part| part == b"hf_right"), "{:?}", entry.path());
    }
    client.ask(json!({ "action": "sign-out" })).await;
    assert_eq!(client.ask(look).await["result"]["obstacle"], "login-needed");
}

fn is_intact(model: &Value) -> bool {
    let bad = ["missing", "damaged", "unchecked", "arriving", "other"];
    model["check"].is_null() && model["queued"] == false && bad.iter().all(|kind| model[*kind] == 0)
}

/// Opens an address like a browser and returns the whole answer.
async fn visit(url: &str) -> String {
    let rest = url.strip_prefix("http://").unwrap();
    let (host, path) = rest.split_once('/').unwrap();
    let mut stream = tokio::net::TcpStream::connect(host).await.unwrap();
    let question = format!("GET /{path} HTTP/1.1\r\nHost: {host}\r\n\r\n");
    stream.write_all(question.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}

#[tokio::test]
async fn signs_in_with_the_browser() {
    let mut behavior = Behavior::new(81, MB);
    repository(&mut behavior);
    behavior.pages[0].1 = behavior.pages[0].1.replace("\"gated\":false", "\"gated\":\"auto\"");
    behavior.gate = Some(("first".into(), true));
    // It is due at once, so that the renewal shows.
    let keys = |key: &str, renewal: &str, lasts: u32| {
        format!(
            r#"{{"access_token":"{key}","refresh_token":"{renewal}","expires_in":{lasts},
                "token_type":"bearer","scope":"openid profile gated-repos"}}"#
        )
    };
    behavior.pages.push(("/oauth/token".into(), keys("first", "again-1", 28800)));
    behavior.pages.push(("/oauth/revoke".into(), "{}".into()));
    let about = r#"{"sub":"1","preferred_username":"someone"}"#;
    behavior.private_pages = vec![("/oauth/userinfo".into(), "first".into(), about.into())];
    let server = Server::start(behavior);
    let mut setup = Setup::with_site("browser", &server.url(""));
    let mut client = Client::greeted(&setup.name).await;
    let ask = |action: &str| json!({ "action": action });
    let asked = |page: &str, name: &str| {
        let page = reqwest::Url::parse(page).unwrap();
        page.query_pairs().find(|(key, _)| key == name).unwrap().1.into_owned()
    };

    // The person says no.
    let page = client.ask(ask("browser-sign-in")).await["result"]["page"].clone();
    let page = page.as_str().unwrap();
    assert!(page.starts_with(&server.url("oauth/authorize?")), "{page}");
    let (back, state) = (asked(page, "redirect_uri"), asked(page, "state"));
    assert!(visit(&format!("{back}?code=x&state=wrong")).await.contains("404"));
    visit(&format!("{back}?error=access_denied&state={state}")).await;
    let answer = client.ask(ask("browser-signed-in")).await;
    assert_eq!(answer["error"]["kind"], "login-declined");
    assert!(server.forms().is_empty());

    // A new try ends the one before.
    client.ask(ask("browser-sign-in")).await;
    let page = client.ask(ask("browser-sign-in")).await["result"]["page"].clone();
    let page = page.as_str().unwrap();
    let (back, state) = (asked(page, "redirect_uri"), asked(page, "state"));
    let last = visit(&format!("{back}?code=the-code&state={state}")).await;
    assert!(last.contains("no-store") && !last.contains("the-code"), "{last}");
    assert_eq!(client.ask(ask("browser-signed-in")).await["result"]["name"], "someone");
    let form = server.forms().remove(0).1;
    assert!(form.contains("code=the-code") && form.contains("code_verifier="), "{form}");
    let account = client.ask(ask("account")).await["result"].clone();
    assert_eq!((&account["name"], &account["byBrowser"]), (&json!("someone"), &json!(true)));
    let models = setup.folder.join("models");
    let look = json!({ "action": "look", "url": "o/n", "folder": models });
    assert_eq!(client.ask(look.clone()).await["result"]["admitted"], true);

    // The next start still knows the key. Then it ends, and a new one is fetched.
    client.ask(ask("quit")).await;
    setup.service.wait().unwrap();
    setup.service = start_with(&setup.name, &setup.folder, &server.url(""));
    let mut client = Client::greeted(&setup.name).await;
    assert_eq!(client.ask(look.clone()).await["result"]["admitted"], true);
    assert_eq!(server.forms().len(), 1);
    client.ask(ask("sign-out")).await;
    for _ in 0..100 {
        if server.forms().len() > 1 {
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    let form = server.forms().remove(1);
    assert!(form.0 == "/oauth/revoke" && form.1.ends_with("token=again-1"), "{form:?}");

    server.change(|b| {
        b.pages.iter_mut().find(|page| page.0 == "/oauth/token").unwrap().1 =
            keys("first", "again-2", 60);
    });
    let page = client.ask(ask("browser-sign-in")).await["result"]["page"].clone();
    let page = page.as_str().unwrap();
    let (back, state) = (asked(page, "redirect_uri"), asked(page, "state"));
    visit(&format!("{back}?code=other&state={state}")).await;
    assert_eq!(client.ask(ask("browser-signed-in")).await["result"]["name"], "someone");
    server.change(|b| {
        b.gate = Some(("second".into(), true));
        b.pages.iter_mut().find(|page| page.0 == "/oauth/token").unwrap().1 =
            keys("second", "again-3", 28800);
    });
    assert_eq!(client.ask(look.clone()).await["result"]["admitted"], true);
    let forms = server.forms();
    let form = &forms.last().unwrap().1;
    assert!(form.contains("grant_type=refresh_token") && form.ends_with("again-2"), "{form}");

    // Nothing of it is in a file.
    for entry in std::fs::read_dir(&setup.folder).unwrap().flatten() {
        let text = std::fs::read(entry.path()).unwrap_or_default();
        assert!(!text.windows(6).any(|part| part == b"again-"), "{:?}", entry.path());
    }
    client.ask(ask("sign-out")).await;
    assert_eq!(client.ask(look).await["result"]["obstacle"], "login-needed");
}

#[tokio::test]
async fn a_single_file_is_checked_and_gets_into_the_library() {
    let mut behavior = Behavior::new(82, MB);
    let sha256 = repository(&mut behavior);
    let server = Server::start(behavior);
    let setup = Setup::with_site("single", &server.url(""));
    let mut client = Client::greeted(&setup.name).await;
    let link = "https://huggingface.co/o/n/blob/main/m-Q8_0.gguf";
    let add = json!({ "action": "add", "url": link, "folder": setup.folder });
    let id = client.ask(add.clone()).await["result"]["download"].clone();
    let done = client.until(&id, |d| d["status"] == "completed").await;
    assert_eq!(done["verifiable"], true, "{done}");
    assert_eq!(client.ask(add).await["result"]["duplicate"], id);
    let model = client.model(is_intact).await;
    assert_eq!((&model["repo"], &model["found"]), (&json!("o/n"), &json!(false)), "{model}");

    // Somebody deletes the file with another program.
    assert_eq!(client.ask(json!({ "action": "gone" })).await["result"], json!([]));
    std::fs::remove_file(setup.folder.join("m-Q8_0.gguf")).unwrap();
    let gone = client.ask(json!({ "action": "gone" })).await["result"].clone();
    assert_eq!(gone, json!([{ "download": id, "files": 1 }]));
    let files = client.ask(json!({ "action": "files", "download": id })).await["result"].clone();
    assert_eq!(files[0]["gone"], true, "{files}");

    // It stays away after the user has taken it off.
    client.ask(json!({ "action": "forget", "model": model["id"] })).await;
    client.ask(json!({ "action": "remove", "download": id })).await;
    let library = client.ask(json!({ "action": "library" })).await["result"].clone();
    assert_eq!(library, json!([]));
    assert_eq!(sha256.len(), 64);
}

#[tokio::test]
async fn finds_models_that_are_already_here() {
    let len = 12 * MB;
    let mut behavior = Behavior::new(83, len);
    repository(&mut behavior);
    let content = behavior.content;
    let list = behavior.pages[0].1.clone();
    let names = |names: &[&str]| {
        let names: Vec<_> = names.iter().map(|n| json!({ "rfilename": n })).collect();
        json!([{ "id": "o/n", "siblings": names }]).to_string()
    };
    let asked =
        |text: &str| format!("/api/models?search={text}&sort=downloads&limit=50&expand=siblings");
    behavior.pages.extend([
        ("/api/models/o/n/revision/c0?blobs=true".into(), list),
        (asked("m-q8_0"), names(&["m-Q8_0.gguf"])),
        (asked("mine"), "[]".into()),
        (asked("mmproj-f16"), names(&["mmproj-F16.gguf"])),
        (asked("mmproj"), names(&["mmproj-F16.gguf"])),
    ]);
    let server = Server::start(behavior);
    let setup = Setup::with_site("scan", &server.url(""));
    let folder = setup.folder.join("old");
    let mut bytes = vec![0; len as usize];
    content.fill(0, &mut bytes);
    std::fs::create_dir_all(folder.join("n")).unwrap();
    std::fs::write(folder.join("n").join("m-Q8_0.gguf"), &bytes).unwrap();
    std::fs::write(folder.join("m-Q8_0 (1).gguf"), &bytes).unwrap();
    std::fs::write(folder.join("mine.gguf"), &bytes[1..]).unwrap();
    std::fs::write(folder.join("mmproj-F16.gguf"), &bytes[..11 * MB as usize]).unwrap();
    std::fs::write(folder.join("small.gguf"), b"x").unwrap();

    let mut client = Client::greeted(&setup.name).await;
    client.ask(json!({ "action": "scan", "folder": folder })).await;
    let state = loop {
        let state = client.ask(json!({ "action": "scan-state" })).await["result"].clone();
        if state["running"].is_null() {
            break state;
        }
        sleep(Duration::from_millis(50)).await;
    };
    let report = &state["report"];
    assert_eq!((&report["files"], &report["problem"]), (&json!(4), &Value::Null), "{report}");
    let found = report["matches"].as_array().unwrap();
    assert_eq!(found.len(), 2, "{report}");
    assert!(found.iter().all(|found| found["repo"] == "o/n"));
    assert_eq!(report["different"][0]["expected"], json!(len));
    assert_eq!(report["unknown"].as_array().unwrap().len(), 1);
    assert_eq!(report["twins"][0]["paths"].as_array().unwrap().len(), 2);

    let in_folder = |found: &Value| found["root"].as_str().unwrap().ends_with("\\n");
    let at = found.iter().position(in_folder).unwrap();
    let take = json!({ "action": "take", "scan": state["scan"], "matches": [at] });
    let id = client.ask(take).await["result"]["models"][0].clone();
    let model = client.model(|_| true).await;
    assert_eq!((&model["found"], &model["unchecked"]), (&json!(true), &json!(1)), "{model}");
    client.ask(json!({ "action": "check", "model": id })).await;
    client.model(is_intact).await;

    // A download into this folder takes it as it is, and it still does not belong to Gigaraft.
    let parent = folder.join("o");
    std::fs::create_dir(&parent).unwrap();
    std::fs::rename(folder.join("n"), parent.join("n")).unwrap();
    client.ask(json!({ "action": "forget", "model": id })).await;
    client.ask(json!({ "action": "scan", "folder": parent })).await;
    let scan = loop {
        let state = client.ask(json!({ "action": "scan-state" })).await["result"].clone();
        if state["running"].is_null() {
            break state["scan"].clone();
        }
        sleep(Duration::from_millis(50)).await;
    };
    let take = json!({ "action": "take", "scan": scan, "matches": [0] });
    let id = client.ask(take).await["result"]["models"][0].clone();
    let get = json!({ "action": "get", "link": "o/n/tree/main", "name": "n", "folder": folder,
                      "paths": ["m-Q8_0.gguf"] });
    let answer = client.ask(get).await;
    assert_eq!(answer["result"]["downloads"], 0, "{answer}");
    let library = client.ask(json!({ "action": "library" })).await["result"].clone();
    assert_eq!(library.as_array().unwrap().len(), 1, "{library}");
    assert_eq!((&library[0]["id"], &library[0]["found"]), (&id, &json!(true)));
    client.ask(json!({ "action": "check", "model": id })).await;
    client.model(is_intact).await;
    let folder = parent;

    // It tells that there is a newer version, but does not touch the file.
    let order = |action: &str| json!({ "action": action, "model": id });
    assert_eq!(client.ask(order("newer")).await["result"], Value::Null);
    server.change(|b| {
        let before = b.content.sha256();
        b.content.seed += 1;
        b.pages[0].1 = b.pages[0].1.replace(&before, &b.content.sha256());
    });
    let newer = client.ask(order("newer")).await["result"].clone();
    assert_eq!(newer, json!({ "files": 1, "size": len }));
    assert_eq!(client.ask(order("update")).await["error"]["kind"], "not-ours");

    // Gigaraft never repairs or deletes what it has not brought.
    std::fs::write(folder.join("n").join("m-Q8_0.gguf"), vec![0; len as usize]).unwrap();
    client.ask(json!({ "action": "check", "model": id })).await;
    client.model(|model| model["damaged"] == 1).await;
    for action in ["repair", "paths", "update"] {
        let answer = client.ask(json!({ "action": action, "model": id })).await;
        assert_eq!(answer["error"]["kind"], "not-ours", "{action}");
    }
}

#[tokio::test]
async fn branches_have_their_own_folder() {
    let mut behavior = Behavior::new(84, MB);
    repository(&mut behavior);
    let list = behavior.pages[0].1.clone();
    let versions = r#"{"tags":[],"branches":[{"name":"main","ref":"refs/heads/main","targetCommit":"c0"},
        {"name":"a/b","ref":"refs/heads/a/b","targetCommit":"c0"}],"converts":[]}"#;
    behavior.pages.extend([
        ("/api/models/o/n/refs".into(), versions.into()),
        ("/api/models/o/n/revision/a%2Fb?blobs=true".into(), list.clone()),
        ("/api/models/o/n/revision/c0?blobs=true".into(), list),
    ]);
    let server = Server::start(behavior);
    let setup = Setup::with_site("branches", &server.url(""));
    let mut client = Client::greeted(&setup.name).await;
    let ask = json!({ "action": "versions", "link": "o/n/tree/main" });
    let versions = client.ask(ask).await["result"].clone();
    let link = versions["branches"][1]["link"].clone();
    assert_eq!(link, "o/n/tree/a%2Fb");
    let models = setup.folder.join("models");
    let look = json!({ "action": "look", "url": link, "folder": models });
    let offer = client.ask(look).await["result"].clone();
    assert_eq!(offer["folder"], json!(models.join("o").join("n [a-b-c14cdd]")), "{offer}");
    assert_eq!(offer["branch"], "a/b");
    let get = json!({ "action": "get", "link": offer["link"], "commit": offer["commit"], "name": "n",
                      "folder": models, "paths": ["m-Q8_0.gguf"] });
    let answer = client.ask(get).await;
    assert_eq!(answer["result"]["downloads"], 1, "{answer}");
    let model = client.model(is_intact).await;
    assert_eq!(model["branch"], "a/b", "{model}");
}

#[tokio::test]
async fn says_how_a_model_is_used() {
    let mut behavior = Behavior::new(75, MB);
    repository(&mut behavior);
    let list = behavior.pages[0].1.clone();
    let talks = list.replace("\"license:mit\"", "\"license:mit\",\"conversational\"");
    behavior.pages[0].1 = talks.clone();
    // The same model for people who write programs.
    let plain = talks
        .replace("m-Q8_0.gguf", "model.safetensors")
        .replace("m-Q4_K_M-00001-of-00002.gguf", "config.json")
        .replace("m-Q4_K_M-00002-of-00002.gguf", "tokenizer.json")
        .replace("mmproj-F16.gguf", "merges.txt");
    behavior.pages.push(("/api/models/o/plain/revision/main?blobs=true".into(), plain));
    let server = Server::start(behavior);
    let setup = Setup::with_site("usage", &server.url(""));
    let mut client = Client::greeted(&setup.name).await;
    let models = setup.folder.join("models");
    let look = |url: &str| json!({ "action": "look", "url": url, "folder": models });
    let offer = client.ask(look("o/n")).await["result"].clone();
    assert_eq!((&offer["way"], &offer["needed"]), (&json!("chat"), &Value::Null));
    assert_eq!(offer["admitted"], false);
    let offer = client.ask(look("o/plain")).await["result"].clone();
    // Everything but the description.
    assert_eq!((&offer["way"], &offer["needed"]), (&json!("code-chat"), &json!([0, 1, 2, 3])));

    let get = json!({ "action": "get", "link": "o/n/tree/main", "name": "n", "folder": models,
                      "paths": ["m-Q8_0.gguf", "mmproj-F16.gguf"] });
    client.ask(get).await;
    while client.downloads.is_empty() {
        client.ask(json!({ "action": "account" })).await;
        sleep(Duration::from_millis(50)).await;
    }
    let id = client.downloads[0]["id"].clone();
    client.until(&id, |download| download["status"] == "completed").await;
    let usage = client.ask(json!({ "action": "usage", "download": id })).await["result"].clone();
    assert_eq!((&usage["way"], &usage["repo"]), (&json!("chat"), &json!("o/n")));
    let same = client.ask(json!({ "action": "usage", "model": usage["model"] })).await;
    assert_eq!(same["result"], usage);

    // A file that came with a link leads to the page of its model.
    let url = server.url("o/n/resolve/main/m-Q8_0.gguf");
    let add = json!({ "action": "add", "url": url, "folder": setup.folder.join("other") });
    client.ask(add).await;
    while client.downloads.len() < 2 {
        client.ask(json!({ "action": "account" })).await;
        sleep(Duration::from_millis(50)).await;
    }
    let other =
        client.downloads.iter().map(|d| d["id"].clone()).find(|other| *other != id).unwrap();
    client.until(&other, |download| download["status"] == "completed").await;
    let usage = client.ask(json!({ "action": "usage", "download": other })).await;
    assert_eq!(usage["result"]["model"], Value::Null);
    assert_eq!(usage["result"]["link"], "o/n/tree/main");
}
