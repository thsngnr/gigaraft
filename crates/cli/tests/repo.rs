// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! The repository commands from start to end, against a local imitation of the site.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use dm_test_server::{Behavior, Fault, Server};

const SMALL: &str = "hello world\n";
/// `git hash-object` of the text above.
const SMALL_HASH: &str = "3b18e512dba79e4c8300dd08aeb37f8e728b8dad";

struct Site {
    server: Server,
    folder: PathBuf,
}

impl Site {
    fn new(name: &str, edit: impl FnOnce(&mut Behavior)) -> Self {
        let mut behavior = Behavior::new(5, 6 * 1024 * 1024);
        let (len, sha256) = (behavior.content.len, behavior.content.sha256());
        let list = format!(
            r#"{{"sha":"c0","gated":false,"siblings":[
                {{"rfilename":".gitattributes","blobId":"{SMALL_HASH}","size":12}},
                {{"rfilename":"q4/model.gguf","blobId":"x","size":{len},
                  "lfs":{{"sha256":"{sha256}","size":{len}}}}}]}}"#
        );
        behavior.pages = vec![
            ("/api/models/o/n/revision/main?blobs=true".into(), list),
            ("/o/n/resolve/c0/.gitattributes".into(), SMALL.into()),
        ];
        edit(&mut behavior);
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("repo-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        Self { server: Server::start(behavior), folder }
    }

    fn run(&self, command: &str) -> (bool, String) {
        self.command(&[command, "o/n", self.folder.to_str().unwrap()])
    }

    fn folder_only(&self, command: &str) -> (bool, String) {
        self.command(&[command, self.folder.to_str().unwrap()])
    }

    fn command(&self, arguments: &[&str]) -> (bool, String) {
        let Output { status, stdout, stderr } = Command::new(env!("CARGO_BIN_EXE_dm-cli"))
            .args(arguments)
            .env("HF_ENDPOINT", self.server.url(""))
            .output()
            .unwrap();
        let text = [stdout, stderr].concat();
        (status.success(), String::from_utf8(text).unwrap())
    }

    fn model(&self) -> PathBuf {
        self.folder.join("q4").join("model.gguf")
    }
}

#[test]
fn downloads_checks_and_repairs_a_folder() {
    let site = Site::new("repair", |_| {});
    let (ok, text) = site.run("repo-check");
    assert!(!ok && text.contains("0 intact, 2 missing"), "{text}");

    let (ok, text) = site.run("repo-get");
    assert!(ok, "{text}");
    assert_eq!(std::fs::read_to_string(site.folder.join(".gitattributes")).unwrap(), SMALL);
    let (ok, text) = site.run("repo-check");
    assert!(ok && text.contains("2 intact, 0 missing"), "{text}");

    // The same size, one byte changed: only the checksum can tell.
    let mut data = std::fs::read(site.model()).unwrap();
    data[4_000_000] ^= 1;
    std::fs::write(site.model(), &data).unwrap();
    std::fs::write(site.folder.join(".gitattributes"), "hello earth\n").unwrap();
    let (ok, text) = site.run("repo-check");
    assert!(!ok && text.contains("0 intact, 0 missing, 0 wrong size, 2 damaged"), "{text}");

    let (ok, text) = site.run("repo-repair");
    assert!(ok, "{text}");
    assert!(site.run("repo-check").0);
    let kept = site.folder.join("q4").join("model.gguf.damaged");
    assert!(std::fs::read(kept).unwrap() == data, "the old file was not kept");

    let sent = site.server.sent();
    let (ok, text) = site.run("repo-repair");
    assert!(ok, "{text}");
    assert_eq!(site.server.sent(), sent, "downloaded good files again");
}

#[test]
fn never_accepts_wrong_data() {
    // The site announces one file and delivers another of the same size.
    let site = Site::new("wrong", |behavior| behavior.content.seed = 6);
    let (ok, text) = site.run("repo-get");
    assert!(!ok && text.contains("does not match"), "{text}");
    assert!(!site.model().exists());
}

#[test]
fn an_expired_or_refused_file_does_not_stop_the_others() {
    let site = Site::new("refused", |behavior| behavior.faults = [Fault::Status(404, None)].into());
    let (ok, text) = site.run("repo-get");
    assert!(!ok && text.contains("was not found"), "{text}");
    assert!(site.folder.join(".gitattributes").exists());
    let (ok, text) = site.run("repo-get");
    assert!(ok, "{text}");
}

#[test]
fn notices_and_fetches_new_versions() {
    let site = Site::new("update", |_| {});
    assert!(site.run("repo-get").0);
    let (ok, text) = site.folder_only("repo-updates");
    assert!(ok && text.contains("Up to date."), "{text}");

    // Another description is not another model.
    site.server.change(|behavior| {
        behavior.pages[0].1 = behavior.pages[0].1.replace(SMALL_HASH, &"0".repeat(40));
    });
    let (ok, text) = site.folder_only("repo-updates");
    assert!(ok && text.contains("Up to date."), "{text}");

    let old = std::fs::read(site.model()).unwrap();
    site.server.change(|behavior| {
        let before = behavior.content.sha256();
        behavior.content.seed = 77;
        behavior.etag = Some("\"v77\"".into());
        let list = behavior.pages[0].1.replace(&before, &behavior.content.sha256());
        behavior.pages[0].1 = list.replace(&"0".repeat(40), SMALL_HASH);
    });
    let (ok, text) = site.folder_only("repo-updates");
    assert!(ok && text.contains("1 updated, 0 new"), "{text}");
    assert_eq!(std::fs::read(site.model()).unwrap(), old, "looking must not change anything");

    let (ok, text) = site.folder_only("repo-update");
    assert!(ok, "{text}");
    assert!(site.run("repo-check").0);
    assert!(std::fs::read(site.folder.join("q4").join("model.gguf.old")).unwrap() == old);
    assert!(site.folder_only("repo-updates").1.contains("Up to date."));

    std::fs::remove_file(site.model()).unwrap();
    let (ok, text) = site.folder_only("repo-updates");
    assert!(ok && text.contains("1 missing in the folder"), "{text}");
    assert!(site.folder_only("repo-update").0);
    assert!(site.model().exists());
}

#[test]
fn does_not_download_the_same_model_twice() {
    let site = Site::new("twice", |_| {});
    let data = site.folder.join("data");
    let get = |folder: &str, extra: &[&str]| {
        let folder = site.folder.join(folder);
        let mut arguments = vec!["repo-get", "o/n", folder.to_str().unwrap()];
        arguments.extend(["--data", data.to_str().unwrap()]);
        arguments.extend(extra);
        site.command(&arguments)
    };
    assert!(get("one", &[]).0);
    let sent = site.server.sent();
    let (ok, text) = get("two", &[]);
    assert!(!ok && text.contains("there is a copy"), "{text}");
    assert_eq!(site.server.sent(), sent);
    let (ok, text) = get("two", &["--again"]);
    assert!(ok, "{text}");
}

#[test]
fn downloads_a_pasted_list() {
    let site = Site::new("list", |_| {});
    let list = site.folder.join("list.csv");
    let lines =
        format!("name,url\na,{}\nb,{}\n", site.server.url("a.bin"), site.server.url("b.bin"));
    std::fs::write(&list, lines).unwrap();
    let (list, folder) = (list.to_str().unwrap(), site.folder.to_str().unwrap());
    let (ok, text) = site.command(&["batch", list, folder, "--parallel", "2"]);
    assert!(ok && text.contains("Links found: 2"), "{text}");
    assert!(site.folder.join("a.bin").exists() && site.folder.join("b.bin").exists());
    let sent = site.server.sent();
    assert!(site.command(&["batch", list, folder]).1.contains("there is a copy"));
    assert_eq!(site.server.sent(), sent);
}
