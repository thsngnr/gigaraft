// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Kills the program without warning, again and again, until the download is complete.

use std::fs::OpenOptions;
use std::os::windows::fs::FileExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use dm_engine::{Engine, Options, Status};
use dm_test_server::{Behavior, Server};

const MB: u64 = 1024 * 1024;

#[test]
fn finishes_correctly_despite_being_killed_repeatedly() {
    let folder =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("crash-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let mut behavior = Behavior::new(99, 24 * MB + 4321);
    behavior.bytes_per_second = Some(300_000);
    // The connection is bad as well.
    behavior.cut_every = Some(500_000);
    let content = behavior.content;
    let server = Server::start(behavior);
    let url = server.url("file.bin");

    let mut kills = 0;
    let mut safe = vec![0; 8];
    loop {
        let seen = server.requests().len();
        let mut program = Command::new(env!("CARGO_BIN_EXE_dm-cli"))
            .args(["get", &url, folder.to_str().unwrap(), &content.sha256()])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        // Different moments, so that the kill hits different steps.
        let deadline = Instant::now() + Duration::from_millis(1300 + kills * 170);
        let finished = loop {
            if let Some(status) = program.try_wait().unwrap() {
                assert!(status.success());
                break true;
            }
            if Instant::now() >= deadline {
                program.kill().unwrap();
                program.wait().unwrap();
                break false;
            }
            std::thread::sleep(Duration::from_millis(5));
        };

        // Nothing that was recorded as safe may be requested again.
        if kills > 0 {
            for request in &server.requests()[seen..] {
                let from = request.range.expect("always asks for a range").0;
                let segment = (from / (content.len / 8)).min(7);
                let start = segment * (content.len / 8);
                assert!(from >= start + safe[segment as usize], "downloaded safe data again");
            }
        }

        let engine = Engine::open(&folder.join("downloads.db"), Options::default()).unwrap();
        let info = engine.list().unwrap().remove(0);
        if finished {
            assert_eq!(info.status, Status::Completed);
            let actual = std::fs::read(info.final_path.unwrap()).unwrap();
            let mut expected = vec![0; content.len as usize];
            content.fill(0, &mut expected);
            assert!(actual == expected, "the file is corrupted");
            break;
        }
        kills += 1;
        assert!(kills < 40, "no progress");

        // A power cut can lose everything that was not flushed. Imitate that by
        // destroying all bytes that are not recorded as safe.
        let written: Vec<u64> = info.segments.iter().map(|segment| segment.written).collect();
        assert_eq!(written.len(), 8);
        assert!(written.iter().zip(&safe).all(|(now, before)| now >= before));
        safe = written;
        let part = OpenOptions::new().write(true).open(info.part_path.unwrap()).unwrap();
        for segment in &info.segments {
            let from = segment.start + segment.written;
            let garbage = vec![0xEE; (segment.end.unwrap() - from) as usize];
            let mut done = 0;
            while done < garbage.len() {
                done += part.seek_write(&garbage[done..], from + done as u64).unwrap();
            }
        }
    }
    println!("killed {kills} times, sent {} of {} bytes", server.sent(), content.len);
    assert!(kills >= 5, "only {kills} kills; the test proved too little");
}
