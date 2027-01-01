// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! End-to-end downloads against a server that misbehaves on purpose.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use dm_engine::{
    DownloadId, DownloadInfo, Engine, ErrorKind, Hours, NewDownload, Options, Rules, SetInfo,
    Status,
};
use dm_test_server::{Behavior, Content, Fault, Framing, Server};
use sha1::{Digest, Sha1};

const MB: u64 = 1024 * 1024;

fn fresh_folder() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    // Windows gives the number of an old process to a new one.
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

fn options() -> Options {
    Options {
        max_retries: 4,
        retry_delay: Duration::from_millis(20),
        stall_timeout: Duration::from_millis(1500),
        checkpoint_interval: Duration::from_millis(100),
        requeue_delay: Duration::from_millis(200),
        slow_after: Duration::from_millis(800),
        ..Options::default()
    }
}

struct Setup {
    server: Server,
    engine: Engine,
    folder: PathBuf,
}

impl Setup {
    fn new(behavior: Behavior) -> Self {
        let folder = fresh_folder();
        let engine = Engine::open(&folder.join("list.db"), options()).unwrap();
        Self { server: Server::start(behavior), engine, folder }
    }

    fn add(&self, path: &str) -> DownloadId {
        self.add_with(path, None)
    }

    fn add_with(&self, path: &str, sha256: Option<String>) -> DownloadId {
        let new = NewDownload {
            url: self.server.url(path),
            directory: self.folder.clone(),
            file_name: None,
            sha256,
            ..NewDownload::default()
        };
        self.engine.add(new).unwrap()
    }

    async fn finish(&self, id: DownloadId) -> DownloadInfo {
        self.engine.start(id).unwrap();
        tokio::time::timeout(Duration::from_secs(40), self.engine.wait(id))
            .await
            .expect("the download hangs")
            .unwrap()
    }

    /// Runs until at least `bytes` have arrived, then pauses.
    async fn pause_after(&self, id: DownloadId, bytes: u64) -> DownloadInfo {
        self.engine.start(id).unwrap();
        for _ in 0..2000 {
            if self.engine.get(id).unwrap().downloaded >= bytes {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let info = self.engine.pause(id).await.unwrap();
        assert_eq!(info.status, Status::Paused, "{:?}", info.error);
        assert!(info.downloaded >= bytes);
        info
    }
}

#[track_caller]
fn assert_complete(info: &DownloadInfo, content: Content) {
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    assert_same(info.final_path.as_ref().unwrap(), content);
    assert!(!info.part_path.as_ref().unwrap().exists());
}

#[track_caller]
fn assert_same(path: &Path, content: Content) {
    let actual = std::fs::read(path).unwrap();
    let mut expected = vec![0; content.len as usize];
    content.fill(0, &mut expected);
    assert_eq!(actual.len(), expected.len());
    assert!(actual == expected, "the file is corrupted");
}

#[track_caller]
fn assert_failed(info: &DownloadInfo, kind: ErrorKind) {
    assert_eq!(info.status, Status::Failed);
    assert_eq!(info.error.as_ref().unwrap().kind, kind, "{:?}", info.error);
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_in_parallel_segments() {
    let mut behavior = Behavior::new(1, 16 * MB + 12345);
    behavior.bytes_per_second = Some(8 * MB);
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let info = setup.finish(setup.add("file.bin?token=secret")).await;
    assert_complete(&info, content);
    assert_eq!(info.segments.len(), 8);
    assert!(info.resumable && info.length_verified);
    assert!(setup.server.peak_connections() >= 6);
    assert_eq!(info.final_path.as_ref().unwrap().file_name().unwrap(), "file.bin");

    let mark = format!("{}:Zone.Identifier", info.final_path.unwrap().display());
    let mark = std::fs::read_to_string(mark).unwrap();
    assert!(mark.contains("ZoneId=3"));
    assert!(!mark.contains("secret"));
}

#[tokio::test(flavor = "multi_thread")]
async fn survives_a_connection_that_keeps_breaking() {
    for reset in [false, true] {
        let mut behavior = Behavior::new(2, 12 * MB);
        behavior.cut_every = Some(200_000);
        behavior.reset = reset;
        let content = behavior.content;
        let setup = Setup::new(behavior);
        let info = setup.finish(setup.add("file.bin")).await;
        assert_complete(&info, content);
        assert!(setup.server.requests().len() >= 60);
        if !reset {
            // Every byte that arrived was kept.
            assert_eq!(setup.server.sent(), content.len);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pause_keeps_everything_and_resume_continues() {
    let mut behavior = Behavior::new(3, 16 * MB);
    behavior.bytes_per_second = Some(MB);
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let id = setup.add("file.bin");
    let paused = setup.pause_after(id, 4 * MB).await;
    let recorded: u64 = paused.segments.iter().map(|s| s.written).sum();
    assert_eq!(recorded, paused.downloaded);

    tokio::time::sleep(Duration::from_millis(300)).await;
    let before = setup.server.sent();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(setup.server.sent(), before, "still downloading while paused");

    let requests = setup.server.requests().len();
    setup.server.change(|b| b.bytes_per_second = None);
    let info = setup.finish(id).await;
    assert_complete(&info, content);
    let resumed = &setup.server.requests()[requests..];
    assert_eq!(resumed.len(), 8);
    for segment in &paused.segments {
        let from = segment.start + segment.written;
        assert!(resumed.iter().any(|r| r.range.unwrap().0 == from), "did not continue at {from}");
    }
    assert_eq!(setup.server.sent() - before, content.len - paused.downloaded);
}

#[tokio::test(flavor = "multi_thread")]
async fn falls_back_to_one_connection_without_range_support() {
    let mut behavior = Behavior::new(4, 5 * MB);
    behavior.ranges = false;
    behavior.faults = [Fault::CutAfter(2 * MB)].into();
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let info = setup.finish(setup.add("file.bin")).await;
    assert_complete(&info, content);
    assert!(!info.resumable);
    assert_eq!(setup.server.requests().len(), 2);
    assert_eq!(setup.server.peak_connections(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn gives_up_when_it_can_never_finish() {
    let mut behavior = Behavior::new(5, 5 * MB);
    behavior.ranges = false;
    behavior.cut_every = Some(MB);
    let setup = Setup::new(behavior);
    let info = setup.finish(setup.add("file.bin")).await;
    assert_failed(&info, ErrorKind::Network);
    assert_eq!(setup.server.requests().len(), 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn never_mixes_two_versions_of_a_file() {
    let mut behavior = Behavior::new(6, 8 * MB);
    behavior.bytes_per_second = Some(MB);
    let setup = Setup::new(behavior);
    let id = setup.add("file.bin");
    let paused = setup.pause_after(id, 2 * MB).await;

    let changed = Behavior::new(7, 8 * MB);
    let content = changed.content;
    setup.server.change(|b| *b = changed);
    let info = setup.finish(id).await;
    assert_failed(&info, ErrorKind::RemoteChanged);
    assert!(info.downloaded >= paused.downloaded, "the old data was thrown away");
    assert!(info.part_path.unwrap().exists());

    setup.engine.restart(id).unwrap();
    assert_complete(&setup.engine.wait(id).await.unwrap(), content);
}

#[tokio::test(flavor = "multi_thread")]
async fn notices_a_change_even_without_etag_or_date() {
    let mut behavior = Behavior::new(8, 4 * MB);
    behavior.etag = None;
    behavior.bytes_per_second = Some(4 * MB);
    let setup = Setup::new(behavior.clone());
    let id = setup.add("file.bin");
    let paused = setup.pause_after(id, MB).await;
    assert_eq!(paused.segments.len(), 1);

    let original = behavior.content;
    setup.server.change(|b| b.content.seed = 9);
    assert_failed(&setup.finish(id).await, ErrorKind::RemoteChanged);

    setup.server.change(|b| b.content = original);
    assert_complete(&setup.finish(id).await, original);
}

#[tokio::test(flavor = "multi_thread")]
async fn ignores_answers_that_do_not_fit() {
    for fault in [Fault::WrongContentRange, Fault::IgnoreRange, Fault::HtmlPage] {
        let mut behavior = Behavior::new(10, 8 * MB);
        behavior.bytes_per_second = Some(2 * MB);
        let content = behavior.content;
        let setup = Setup::new(behavior);
        let id = setup.add("file.bin");
        setup.pause_after(id, 2 * MB).await;
        setup.server.change(|b| {
            b.bytes_per_second = None;
            b.faults = [fault; 4].into();
        });
        assert_complete(&setup.finish(id).await, content);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn waits_as_long_as_a_busy_server_asks() {
    let mut behavior = Behavior::new(11, 3 * MB);
    behavior.faults = [Fault::Status(503, Some(1)), Fault::Status(500, None)].into();
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let started = std::time::Instant::now();
    assert_complete(&setup.finish(setup.add("file.bin")).await, content);
    assert!(started.elapsed() >= Duration::from_secs(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_link_can_be_replaced() {
    let mut behavior = Behavior::new(12, 8 * MB);
    behavior.bytes_per_second = Some(MB);
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let id = setup.add("file.bin?token=old");
    let paused = setup.pause_after(id, 2 * MB).await;
    setup.server.change(|b| b.refuse_with = Some(403));
    let info = setup.finish(id).await;
    assert_failed(&info, ErrorKind::LinkExpired);
    assert_eq!(info.downloaded, paused.downloaded);
    assert!(!info.error.unwrap().detail.contains("token"));

    setup.server.change(|b| {
        b.refuse_with = None;
        b.bytes_per_second = None;
    });
    setup.engine.refresh_url(id, &setup.server.url("other?token=new")).unwrap();
    let before = setup.server.sent();
    assert_complete(&setup.finish(id).await, content);
    assert_eq!(setup.server.sent() - before, content.len - paused.downloaded);
}

#[tokio::test(flavor = "multi_thread")]
async fn another_site_can_deliver_the_rest() {
    let mut behavior = Behavior::new(12, 8 * MB);
    behavior.bytes_per_second = Some(MB);
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let mut other = Behavior::new(12, 8 * MB);
    other.etag = Some("\"its own\"".into());
    let other = Server::start(other);

    let unknown = setup.add("unknown.bin");
    assert!(setup.engine.switch_source(unknown, &other.url("a")).is_err());

    let id = setup.add_with("file.bin", Some(content.sha256()));
    let paused = setup.pause_after(id, 3 * MB).await;
    setup.server.change(|b| b.offline = true);
    setup.engine.switch_source(id, &other.url("mirror/file.bin")).unwrap();
    assert_complete(&setup.finish(id).await, content);
    // Only the rest, and a little of what is there to compare it.
    let rest = content.len - paused.downloaded;
    assert!((rest..rest + MB).contains(&other.sent()), "{} of {rest}", other.sent());
}

#[tokio::test(flavor = "multi_thread")]
async fn reports_missing_and_forbidden_files() {
    for (status, kind) in [(404, ErrorKind::NotFound), (403, ErrorKind::AccessDenied)] {
        let mut behavior = Behavior::new(13, MB);
        behavior.refuse_with = Some(status);
        let setup = Setup::new(behavior);
        assert_failed(&setup.finish(setup.add("file.bin")).await, kind);
        assert_eq!(setup.server.requests().len(), 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn copes_with_servers_that_limit_connections() {
    for status in [503, 403] {
        let mut behavior = Behavior::new(14, 8 * MB);
        behavior.bytes_per_second = Some(4 * MB);
        behavior.connection_limit = Some((2, status));
        let content = behavior.content;
        let setup = Setup::new(behavior);
        assert_complete(&setup.finish(setup.add("file.bin")).await, content);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn replaces_a_stalled_connection() {
    let mut behavior = Behavior::new(15, 4 * MB);
    behavior.faults = [Fault::StallAfter(300_000), Fault::StallAfter(0)].into();
    let content = behavior.content;
    let setup = Setup::new(behavior);
    assert_complete(&setup.finish(setup.add("file.bin")).await, content);
}

#[tokio::test(flavor = "multi_thread")]
async fn continues_after_an_outage_that_outlasts_the_retries() {
    let mut behavior = Behavior::new(16, 8 * MB);
    behavior.bytes_per_second = Some(MB);
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let id = setup.add("file.bin");
    setup.pause_after(id, 2 * MB).await;
    setup.engine.start(id).unwrap();
    setup.server.change(|b| b.offline = true);
    let info = setup.engine.wait(id).await.unwrap();
    assert_failed(&info, ErrorKind::Network);
    assert!(info.downloaded >= 2 * MB);

    setup.server.change(|b| {
        b.offline = false;
        b.bytes_per_second = None;
    });
    assert_complete(&setup.finish(id).await, content);
}

#[tokio::test(flavor = "multi_thread")]
async fn handles_unknown_lengths() {
    for framing in [Framing::Chunked, Framing::UntilClose] {
        let mut behavior = Behavior::new(17, 3 * MB + 7);
        behavior.ranges = false;
        behavior.framing = framing;
        if framing == Framing::Chunked {
            behavior.faults = [Fault::CutAfter(MB)].into();
        }
        let content = behavior.content;
        let setup = Setup::new(behavior);
        let info = setup.finish(setup.add("file.bin")).await;
        assert_complete(&info, content);
        assert_eq!(info.total, Some(content.len));
        assert_eq!(info.length_verified, framing == Framing::Chunked);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn handles_an_empty_file() {
    let behavior = Behavior::new(18, 0);
    let content = behavior.content;
    let setup = Setup::new(behavior);
    assert_complete(&setup.finish(setup.add("empty.txt")).await, content);
}

#[tokio::test(flavor = "multi_thread")]
async fn verifies_the_checksum() {
    let behavior = Behavior::new(19, 2 * MB);
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let good = setup.finish(setup.add_with("a.bin", Some(content.sha256().to_uppercase()))).await;
    assert_complete(&good, content);

    let bad = setup.finish(setup.add_with("b.bin", Some("0".repeat(64)))).await;
    assert_failed(&bad, ErrorKind::HashMismatch);
    assert!(!setup.folder.join("b.bin").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn never_replaces_existing_files() {
    let behavior = Behavior::new(20, MB);
    let content = behavior.content;
    let setup = Setup::new(behavior);
    std::fs::write(setup.folder.join("a.bin"), "mine").unwrap();
    let ids = [setup.add("a.bin"), setup.add("a.bin"), setup.add("a.bin")];
    for id in ids {
        setup.engine.start(id).unwrap();
    }
    let mut names = Vec::new();
    for id in ids {
        let info = setup.engine.wait(id).await.unwrap();
        assert_complete(&info, content);
        names.push(info.final_path.unwrap().file_name().unwrap().to_owned());
    }
    names.sort();
    assert_eq!(names, ["a (1).bin", "a (2).bin", "a (3).bin"]);
    assert_eq!(std::fs::read_to_string(setup.folder.join("a.bin")).unwrap(), "mine");
}

#[tokio::test(flavor = "multi_thread")]
async fn keeps_server_names_inside_the_folder() {
    let mut behavior = Behavior::new(21, 1000);
    behavior.content_disposition = Some(r#"attachment; filename="..\..\evil.exe""#.into());
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let info = setup.finish(setup.add("x")).await;
    assert_complete(&info, content);
    assert_eq!(info.final_path.unwrap().parent().unwrap(), setup.folder);
}

#[tokio::test(flavor = "multi_thread")]
async fn starts_over_when_the_partial_file_was_deleted() {
    let mut behavior = Behavior::new(22, 4 * MB);
    behavior.bytes_per_second = Some(MB);
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let id = setup.add("file.bin");
    let paused = setup.pause_after(id, MB).await;
    std::fs::remove_file(paused.part_path.unwrap()).unwrap();
    setup.server.change(|b| b.bytes_per_second = None);
    assert_complete(&setup.finish(id).await, content);
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_counts_as_interruption_and_locks_out_a_second_process() {
    let mut behavior = Behavior::new(23, 8 * MB);
    behavior.bytes_per_second = Some(100_000);
    let content = behavior.content;
    let Setup { server, engine, folder } = Setup::new(behavior);
    let database = folder.join("list.db");
    let new = NewDownload {
        url: server.url("file.bin"),
        directory: folder.clone(),
        ..NewDownload::default()
    };
    let id = engine.add(new).unwrap();
    engine.start(id).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(Engine::open(&database, options()).is_err());
    engine.shutdown().await;
    let stopped = engine.get(id).unwrap();
    assert_eq!(stopped.status, Status::Downloading);
    assert!(stopped.downloaded > 0);
    drop(engine);

    server.change(|b| b.bytes_per_second = None);
    let engine = Engine::open(&database, options()).unwrap();
    assert_eq!(engine.resume_interrupted().unwrap(), [id]);
    assert_complete(&engine.wait(id).await.unwrap(), content);
}

#[tokio::test(flavor = "multi_thread")]
async fn remove_deletes_only_the_partial_file() {
    let mut behavior = Behavior::new(24, 4 * MB);
    behavior.bytes_per_second = Some(MB);
    let setup = Setup::new(behavior);
    let id = setup.add("file.bin");
    let part = setup.pause_after(id, MB).await.part_path.unwrap();
    setup.engine.remove(id).await.unwrap();
    assert!(!part.exists());
    assert!(setup.engine.get(id).is_err());

    setup.server.change(|b| b.bytes_per_second = None);
    let id = setup.add("file.bin");
    let done = setup.finish(id).await.final_path.unwrap();
    setup.engine.remove(id).await.unwrap();
    assert!(done.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_never_share_a_partial_file() {
    let mut behavior = Behavior::new(26, 4 * MB);
    behavior.bytes_per_second = Some(MB);
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let first = setup.add("file.bin");
    let part = setup.pause_after(first, MB).await.part_path.unwrap();
    std::fs::remove_file(part).unwrap();

    let second = setup.add("file.bin");
    let part = setup.pause_after(second, MB).await.part_path.unwrap();
    setup.engine.remove(first).await.unwrap();
    assert!(part.exists(), "removing one download deleted the data of another");
    setup.server.change(|b| b.bytes_per_second = None);
    assert_complete(&setup.finish(second).await, content);
}

#[tokio::test(flavor = "multi_thread")]
async fn replaces_a_connection_that_only_trickles() {
    let mut behavior = Behavior::new(27, 4 * MB);
    behavior.faults = [Fault::Slow(40)].into();
    let content = behavior.content;
    let setup = Setup::new(behavior);
    assert_complete(&setup.finish(setup.add("file.bin")).await, content);
}

#[tokio::test(flavor = "multi_thread")]
async fn replaces_a_connection_that_is_much_slower_than_the_others() {
    let mut behavior = Behavior::new(31, 32 * MB);
    behavior.bytes_per_second = Some(2 * MB);
    behavior.faults = [Fault::Slow(5000)].into();
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let started = std::time::Instant::now();
    assert_complete(&setup.finish(setup.add("file.bin")).await, content);
    // Nobody helps with the last 512 KB of a segment, and they would take 100 seconds.
    assert!(started.elapsed() < Duration::from_secs(15), "took {:?}", started.elapsed());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_link_does_not_end_what_is_running() {
    let mut behavior = Behavior::new(32, 16 * MB);
    behavior.bytes_per_second = Some(MB);
    behavior.faults = [Fault::CutAfter(MB)].into();
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let id = setup.add("file.bin");
    setup.engine.start(id).unwrap();
    until("all connections", || setup.server.requests().len() >= 8).await;
    setup.server.change(|b| b.refuse_with = Some(403));
    let info = setup.engine.wait(id).await.unwrap();
    assert_failed(&info, ErrorKind::LinkExpired);
    // One of eight was cut in the middle, the others finished their share.
    assert_eq!(info.downloaded, 15 * MB);

    setup.server.change(|b| b.refuse_with = None);
    assert_complete(&setup.finish(id).await, content);
}

#[tokio::test(flavor = "multi_thread")]
async fn copes_with_short_answers_and_a_busy_site() {
    let mut behavior = Behavior::new(33, 16 * MB);
    behavior.bytes_per_second = Some(8 * MB);
    let busy = [Fault::Status(429, Some(1)); 5];
    let short = [Fault::ShortRange(300_000), Fault::ShortRange(1), Fault::ShortRange(700_000)];
    behavior.faults = short.into_iter().chain(busy).chain(short).collect();
    let content = behavior.content;
    let setup = Setup::new(behavior);
    assert_complete(&setup.finish(setup.add("file.bin")).await, content);
}

#[tokio::test(flavor = "multi_thread")]
async fn another_length_means_another_file() {
    let mut behavior = Behavior::new(34, 8 * MB);
    behavior.bytes_per_second = Some(MB);
    let setup = Setup::new(behavior);
    let id = setup.add("file.bin");
    let paused = setup.pause_after(id, 2 * MB).await;
    setup.server.change(|b| b.faults = [Fault::WrongTotal; 8].into());
    let info = setup.finish(id).await;
    assert_failed(&info, ErrorKind::RemoteChanged);
    assert!(info.downloaded >= paused.downloaded);
}

/// Everything that can go wrong on the way, in an order that nobody has thought of.
#[tokio::test(flavor = "multi_thread")]
async fn survives_any_mixture_of_faults() {
    let mut downloads = tokio::task::JoinSet::new();
    for seed in 0..10 {
        downloads.spawn(async move {
            let mut random = fastrand::Rng::with_seed(seed);
            let mut behavior = Behavior::new(100 + seed, 12 * MB);
            behavior.bytes_per_second = Some(4 * MB);
            behavior.faults = (0..40)
                .map(|_| match random.u8(..12) {
                    0 => Fault::Status(429, Some(1)),
                    1 => Fault::Status(503, None),
                    2 => Fault::WrongContentRange,
                    3 => Fault::IgnoreRange,
                    4 => Fault::HtmlPage,
                    5 => Fault::StallAfter(random.u64(..MB)),
                    6 | 7 => Fault::CutAfter(random.u64(..MB)),
                    8 | 9 => Fault::ResetAfter(random.u64(..MB)),
                    10 => Fault::Slow(random.u64(100..20_000)),
                    _ => Fault::ShortRange(random.u64(1..MB)),
                })
                .collect();
            // The very first answer decides what the file is.
            behavior.faults.push_front(Fault::CutAfter(random.u64(..MB)));
            let content = behavior.content;
            let folder = fresh_folder();
            let options = Options { max_retries: 20, ..options() };
            let engine = Engine::open(&folder.join("list.db"), options).unwrap();
            let setup = Setup { server: Server::start(behavior), engine, folder };
            let id = setup.add("file.bin");
            // A pause in the middle has to cope with it as well.
            setup.pause_after(id, random.u64(MB..6 * MB)).await;
            let info = setup.finish(id).await;
            assert!(info.error.is_none(), "seed {seed}: {:?}", info.error);
            assert_complete(&info, content);
        });
    }
    while let Some(done) = downloads.join_next().await {
        done.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn idle_connections_help_a_slow_one() {
    let mut behavior = Behavior::new(28, 32 * MB);
    behavior.faults = [Fault::Slow(200_000)].into();
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let started = std::time::Instant::now();
    let info = setup.finish(setup.add("file.bin")).await;
    assert_complete(&info, content);
    // The slow connection alone would need 20 seconds for its share.
    assert!(started.elapsed() < Duration::from_secs(10), "took {:?}", started.elapsed());
    assert!(info.segments.len() > 8);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_split_download_can_be_paused_and_continued() {
    let mut behavior = Behavior::new(29, 32 * MB);
    behavior.faults = [Fault::Slow(100_000), Fault::Slow(100_000)].into();
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let id = setup.add_with("file.bin", Some(content.sha256()));
    setup.engine.start(id).unwrap();
    for _ in 0..1000 {
        if setup.engine.get(id).unwrap().segments.len() > 8 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let paused = setup.engine.pause(id).await.unwrap();
    assert!(paused.segments.len() > 8);
    let mut ranges: Vec<_> = paused.segments.iter().map(|s| (s.start, s.end.unwrap())).collect();
    ranges.sort_unstable();
    assert!(ranges.windows(2).all(|pair| pair[0].1 == pair[1].0), "gap or overlap: {ranges:?}");
    assert_complete(&setup.finish(id).await, content);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shortened_partial_file_is_never_published() {
    let mut behavior = Behavior::new(30, 2 * MB);
    behavior.ranges = false;
    let content = behavior.content;
    let setup = Setup::new(behavior);
    // The wrong checksum keeps the finished data in the partial file.
    let id = setup.add_with("file.bin", Some("0".repeat(64)));
    let part = setup.finish(id).await.part_path.unwrap();
    std::fs::OpenOptions::new().write(true).open(part).unwrap().set_len(1000).unwrap();
    setup.engine.expect_sha256(id, &content.sha256()).unwrap();
    assert_complete(&setup.finish(id).await, content);
}

/// Hours that begin in one hour, so they are certainly over or not yet reached now.
fn closed_now() -> Hours {
    let now = dm_engine::local_minute();
    Hours { from: (now + 60) % 1440, to: (now + 120) % 1440, otherwise: None }
}

async fn until(what: &str, mut condition: impl FnMut() -> bool) {
    for _ in 0..2000 {
        if condition() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("never happened: {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_queue_keeps_its_order_and_its_limit() {
    let mut behavior = Behavior::new(31, 3 * MB);
    behavior.bytes_per_second = Some(4 * MB);
    let content = behavior.content;
    let setup = Setup::new(behavior);
    setup.engine.set_rules(Rules { max_active: 1, ..Rules::default() });
    let ids: Vec<_> = (0..3).map(|n| setup.add(&format!("{n}.bin"))).collect();
    for id in &ids {
        setup.engine.enqueue(*id).unwrap();
    }
    for (n, id) in ids.iter().enumerate() {
        assert_complete(&setup.engine.wait(*id).await.unwrap(), content);
        let later = ids[n + 1..].iter().map(|id| setup.engine.get(*id).unwrap().status);
        assert!(later.skip(1).all(|status| status == Status::Waiting));
    }
    // Three segments per file, and never two files at once.
    assert!(setup.server.peak_connections() <= 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_queue_only_runs_during_its_hours() {
    let mut behavior = Behavior::new(32, 8 * MB);
    behavior.bytes_per_second = Some(MB);
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let closed = Rules { hours: Some(closed_now()), ..Rules::default() };
    setup.engine.set_rules(closed.clone());
    let id = setup.add("file.bin");
    setup.engine.enqueue(id).unwrap();
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(setup.engine.get(id).unwrap().status, Status::Waiting);
    assert!(setup.server.requests().is_empty());

    // Unless the user does not want to wait.
    let hurried: Vec<_> = (0..4).map(|i| setup.add(&format!("now{i}.bin"))).collect();
    for id in &hurried {
        setup.engine.hurry(*id).unwrap();
    }
    let status = |id: &DownloadId| setup.engine.get(*id).unwrap().status;
    assert_eq!(status(&hurried[2]), Status::Downloading);
    assert_eq!(status(&hurried[3]), Status::Waiting, "not all at once");
    for id in &hurried {
        assert_complete(&setup.engine.wait(*id).await.unwrap(), content);
    }
    assert_eq!(status(&id), Status::Waiting);

    setup.engine.set_rules(Rules::default());
    until("some progress", || setup.engine.get(id).unwrap().downloaded > 2 * MB).await;
    setup.engine.set_rules(closed);
    until("stopping", || setup.engine.get(id).unwrap().status == Status::Waiting).await;
    let stopped = setup.engine.get(id).unwrap();
    assert!(stopped.downloaded > 2 * MB);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let sent = setup.server.sent();
    setup.server.change(|b| b.bytes_per_second = None);

    // Other times can also mean slower instead of never.
    let slow = Hours { otherwise: Some(2 * MB), ..closed_now() };
    setup.engine.set_rules(Rules { hours: Some(slow), ..Rules::default() });
    let started = std::time::Instant::now();
    assert_complete(&setup.engine.wait(id).await.unwrap(), content);
    assert!(started.elapsed() > Duration::from_millis(1500), "{:?}", started.elapsed());
    assert_eq!(setup.server.sent() - sent, content.len - stopped.downloaded);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_end_of_the_hours_never_throws_data_away() {
    let mut behavior = Behavior::new(37, 3 * MB);
    behavior.bytes_per_second = Some(2 * MB);
    behavior.ranges = false;
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let id = setup.add("file.bin");
    setup.engine.enqueue(id).unwrap();
    until("some progress", || setup.engine.get(id).unwrap().downloaded > MB / 2).await;
    setup.engine.set_rules(Rules { hours: Some(closed_now()), ..Rules::default() });
    assert_complete(&setup.engine.wait(id).await.unwrap(), content);
    assert_eq!(setup.server.requests().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_urgent_download_takes_a_place_and_a_lower_limit_counts_at_once() {
    let mut behavior = Behavior::new(38, 3 * MB);
    behavior.bytes_per_second = Some(MB);
    let content = behavior.content;
    let setup = Setup::new(behavior);
    setup.engine.set_rules(Rules { max_active: 2, ..Rules::default() });
    let ids: Vec<_> = (0..4).map(|i| setup.add(&format!("file{i}.bin"))).collect();
    let running = || {
        let all = ids.iter().enumerate();
        all.filter(|(_, id)| setup.engine.get(**id).unwrap().status == Status::Downloading)
            .map(|(at, _)| at)
            .collect::<Vec<_>>()
    };
    for id in &ids[..3] {
        setup.engine.enqueue(*id).unwrap();
    }
    until("some progress", || {
        ids[..2].iter().all(|id| setup.engine.get(*id).unwrap().downloaded > MB / 4)
    })
    .await;
    setup.engine.hurry(ids[3]).unwrap();
    until("the change", || running() == [0, 3]).await;
    assert!(setup.engine.get(ids[1]).unwrap().downloaded > MB / 4);
    assert!(!setup.engine.if_idle(|| panic!("not idle")));

    setup.engine.set_rules(Rules { max_active: 1, ..Rules::default() });
    until("only one", || running() == [3]).await;
    setup.server.change(|b| b.bytes_per_second = None);
    for id in &ids {
        assert_complete(&setup.engine.wait(*id).await.unwrap(), content);
    }
    let mut acted = false;
    assert!(setup.engine.if_idle(|| acted = true) && acted);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_speed_limit_is_shared_and_can_be_changed() {
    let behavior = Behavior::new(33, 4 * MB);
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let limited = |rate| Rules { bytes_per_second: Some(rate), ..Rules::default() };
    setup.engine.set_rules(limited(4 * MB));
    let ids = [setup.add("a.bin"), setup.add("b.bin")];
    let started = std::time::Instant::now();
    for id in ids {
        setup.engine.enqueue(id).unwrap();
    }
    for id in ids {
        assert_complete(&setup.engine.wait(id).await.unwrap(), content);
    }
    let took = started.elapsed().as_secs_f64();
    assert!((1.7..3.5).contains(&took), "8 MB at 4 MB/s took {took} s");

    // So slow that an unlimited connection would be replaced. Here nothing is wrong with it.
    setup.engine.set_rules(limited(2000));
    let requests = setup.server.requests().len();
    let id = setup.add("c.bin");
    setup.engine.enqueue(id).unwrap();
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(setup.server.requests().len() - requests, 4);
    setup.engine.pause(id).await.unwrap();
    setup.engine.set_rules(Rules::default());
    assert_complete(&setup.finish(id).await, content);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_queue_outlasts_an_outage_but_not_a_broken_server() {
    let mut behavior = Behavior::new(34, 8 * MB);
    behavior.bytes_per_second = Some(2 * MB);
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let id = setup.add("file.bin");
    setup.engine.enqueue(id).unwrap();
    until("some progress", || setup.engine.get(id).unwrap().downloaded > MB).await;
    setup.server.change(|b| b.offline = true);
    until("waiting", || setup.engine.get(id).unwrap().status == Status::Waiting).await;
    assert_eq!(setup.engine.get(id).unwrap().error.unwrap().kind, ErrorKind::Network);
    tokio::time::sleep(Duration::from_secs(2)).await;
    setup.server.change(|b| b.offline = false);
    assert_complete(&setup.engine.wait(id).await.unwrap(), content);

    setup.server.change(|b| b.refuse_with = Some(500));
    let requests = setup.server.requests().len();
    let id = setup.add("other.bin");
    setup.engine.enqueue(id).unwrap();
    assert_failed(&setup.engine.wait(id).await.unwrap(), ErrorKind::Server);
    assert_eq!(setup.server.requests().len() - requests, 3 * 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_download_lets_the_next_one_go_first() {
    let mut slow = Behavior::new(35, 4 * MB);
    slow.bytes_per_second = Some(4000);
    let content = slow.content;
    let setup = Setup::new(slow);
    let fast = Server::start(Behavior::new(36, 4 * MB));
    setup.engine.set_rules(Rules { max_active: 1, yield_below: Some(100_000), ..Rules::default() });
    let first = setup.add("slow.bin");
    let second = setup.engine.add(NewDownload {
        url: fast.url("fast.bin"),
        directory: setup.folder.clone(),
        ..NewDownload::default()
    });
    let second = second.unwrap();
    setup.engine.enqueue(first).unwrap();
    setup.engine.enqueue(second).unwrap();
    let done = tokio::time::timeout(Duration::from_secs(15), setup.engine.wait(second)).await;
    assert_eq!(done.expect("never got its turn").unwrap().status, Status::Completed);
    let first_info = setup.engine.get(first).unwrap();
    assert!(matches!(first_info.status, Status::Waiting | Status::Downloading));
    setup.engine.pause(first).await.unwrap();
    setup.server.change(|b| b.bytes_per_second = None);
    assert_complete(&setup.finish(first).await, content);
}

#[tokio::test(flavor = "multi_thread")]
async fn waiting_downloads_survive_a_restart_and_can_be_paused() {
    let behavior = Behavior::new(37, MB);
    let content = behavior.content;
    let Setup { server, engine, folder } = Setup::new(behavior);
    engine.set_rules(Rules { hours: Some(closed_now()), ..Rules::default() });
    let add = |name: &str| {
        let url = server.url(name);
        engine.add(NewDownload { url, directory: folder.clone(), ..NewDownload::default() })
    };
    let ids = [add("a").unwrap(), add("b").unwrap()];
    for id in ids {
        engine.enqueue(id).unwrap();
    }
    assert_eq!(engine.pause(ids[0]).await.unwrap().status, Status::Paused);
    engine.shutdown().await;
    drop(engine);

    let engine = Engine::open(&folder.join("list.db"), options()).unwrap();
    assert_eq!(engine.resume_interrupted().unwrap(), [ids[1]]);
    assert_complete(&engine.wait(ids[1]).await.unwrap(), content);
    assert_eq!(engine.get(ids[0]).unwrap().status, Status::Paused);
}

#[tokio::test(flavor = "multi_thread")]
async fn recognizes_what_is_already_there() {
    let behavior = Behavior::new(38, MB);
    let hash = behavior.content.sha256();
    let setup = Setup::new(behavior);
    let id = setup.add_with("a.bin", Some(hash.clone()));
    let find = |url: &str, sha: Option<&str>| {
        let found = setup.engine.duplicates(&setup.server.url(url), sha).unwrap();
        found.iter().map(|info| info.id).collect::<Vec<_>>()
    };
    assert_eq!(find("a.bin", None), [id]);
    let path = setup.finish(id).await.final_path.unwrap();
    assert_eq!(find("a.bin", None), [id]);
    assert_eq!(find("mirror.bin", Some(&hash.to_uppercase())), [id]);
    assert!(find("mirror.bin", None).is_empty());
    std::fs::remove_file(path).unwrap();
    assert!(find("a.bin", None).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn small_files_obey_the_speed_limit_too() {
    let setup = Setup::new(Behavior::new(39, 1000));
    setup.engine.set_rules(Rules { bytes_per_second: Some(10_000), ..Rules::default() });
    let ids: Vec<_> = (0..20).map(|n| setup.add(&format!("{n}"))).collect();
    let started = std::time::Instant::now();
    for id in &ids {
        setup.engine.enqueue(*id).unwrap();
    }
    for id in ids {
        assert_eq!(setup.engine.wait(id).await.unwrap().status, Status::Completed);
    }
    assert!(started.elapsed() > Duration::from_millis(1700), "{:?}", started.elapsed());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_set_keeps_its_name_and_checks_git_checksums() {
    let behavior = Behavior::new(41, 100_000);
    let mut bytes = vec![0; 100_000];
    behavior.content.fill(0, &mut bytes);
    let setup = Setup::new(behavior);
    let git = Sha1::new().chain_update("blob 100000\0").chain_update(&bytes).finalize();
    let good: String = git.iter().map(|byte| format!("{byte:02x}")).collect();
    let file = |name: &str, git_blob: &str| NewDownload {
        url: setup.server.url(name),
        directory: setup.folder.clone(),
        git_blob: Some(git_blob.into()),
        expected: Some(100_000),
        ..NewDownload::default()
    };
    let refused = setup.engine.add_set("model", &[file("a", &good), file("b", "no checksum")]);
    assert_eq!(refused.unwrap_err().kind, ErrorKind::InvalidInput);
    assert!(setup.engine.list().unwrap().is_empty(), "all or nothing");

    let files = [file("a", &good), file("b", &"0".repeat(40))];
    let ids = setup.engine.add_set("model", &files).unwrap();
    for id in &ids {
        let info = setup.engine.get(*id).unwrap();
        assert_eq!(info.set, Some(SetInfo { id: ids[0], name: "model".into() }));
        assert_eq!(info.expected, Some(100_000));
        setup.engine.enqueue(*id).unwrap();
    }
    assert_eq!(setup.engine.wait(ids[0]).await.unwrap().status, Status::Completed);
    assert_failed(&setup.engine.wait(ids[1]).await.unwrap(), ErrorKind::HashMismatch);
}

/// Positions beyond 32 bits. Writes 5 GB, so it only runs when asked for:
/// `cargo test --release -- --ignored`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "writes 5 GB"]
async fn downloads_files_larger_than_4_gb() {
    let behavior = Behavior::new(25, 5 * 1024 * MB + 3);
    let content = behavior.content;
    let setup = Setup::new(behavior);
    let id = setup.add_with("big.bin", Some(content.sha256()));
    setup.pause_after(id, 1024 * MB).await;
    setup.engine.start(id).unwrap();
    let info = setup.engine.wait(id).await.unwrap();
    assert_eq!(info.status, Status::Completed, "{:?}", info.error);
    let path = info.final_path.unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().len(), content.len);
    std::fs::remove_file(path).unwrap();
}

/// The address of the file server never gets the key, and open files are asked for without it.
#[tokio::test(flavor = "multi_thread")]
async fn says_who_the_user_is_only_when_asked() {
    let content = Behavior::new(81, 6 * MB).content;
    let files = Server::start(Behavior::new(81, 6 * MB));
    let mut behavior = Behavior::new(81, 6 * MB);
    behavior.moved_to = Some(files.url("").trim_end_matches('/').to_owned());
    behavior.gate = Some(("key".into(), true));
    let setup = Setup::new(behavior);
    let site = setup.server.url("");

    let id = setup.add("gated.bin");
    assert_failed(&setup.finish(id).await, ErrorKind::LoginNeeded);

    setup.engine.log_in(&site, Some("wrong".into()));
    setup.engine.start(id).unwrap();
    assert_failed(&setup.finish(id).await, ErrorKind::LoginRefused);

    setup.engine.log_in(&site, Some("key".into()));
    setup.server.change(|b| b.gate = Some(("key".into(), false)));
    setup.engine.start(id).unwrap();
    assert_failed(&setup.finish(id).await, ErrorKind::NotAdmitted);

    setup.server.change(|b| b.gate = Some(("key".into(), true)));
    setup.engine.start(id).unwrap();
    assert_complete(&setup.finish(id).await, content);
    let sent = files.requests();
    assert!(!sent.is_empty() && sent.iter().all(|request| request.key.is_none()), "{sent:?}");

    setup.server.change(|b| b.gate = None);
    let before = setup.server.requests().len();
    assert_complete(&setup.finish(setup.add("open.bin")).await, content);
    assert!(setup.server.requests()[before..].iter().all(|request| request.key.is_none()));
}

/// A program that was closed in the middle goes on, and losing access does not lose the file.
#[tokio::test(flavor = "multi_thread")]
async fn keeps_what_it_has_when_access_is_taken_away() {
    let mut behavior = Behavior::new(82, 8 * MB);
    behavior.gate = Some(("key".into(), true));
    behavior.bytes_per_second = Some(MB);
    let content = behavior.content;
    let setup = Setup::new(behavior);
    setup.engine.log_in(&setup.server.url(""), Some("key".into()));
    let id = setup.add("gated.bin");
    setup.engine.start(id).unwrap();
    while setup.engine.get(id).unwrap().downloaded < MB {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    setup.engine.pause(id).await.unwrap();
    setup.server.change(|b| b.gate = Some(("key".into(), false)));
    setup.engine.start(id).unwrap();
    let stopped = setup.finish(id).await;
    assert_failed(&stopped, ErrorKind::NotAdmitted);
    assert!(stopped.downloaded >= MB);
    setup.server.change(|b| {
        b.gate = Some(("key".into(), true));
        b.bytes_per_second = None;
    });
    setup.engine.start(id).unwrap();
    assert_complete(&setup.finish(id).await, content);
}
