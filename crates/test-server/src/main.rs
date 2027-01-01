// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Runs the unreliable server on its own, for trying other programs against it.
//!
//! `dm-test-server <port> <megabytes> <bytes per second per connection> <cut after bytes, 0 = never>`
//!
//! Commands on standard input: `stats`, `offline`, `online`, `fast` (lifts the speed limit), `change` (a new version of the
//! file with the same size), `quit`.

use std::io::BufRead;

use dm_test_server::{Behavior, Content, Server};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let numbers: Vec<u64> =
        std::env::args().skip(1).map(|a| a.parse()).collect::<Result<_, _>>()?;
    let [port, megabytes, rate, cut] = numbers[..] else {
        return Err("expected: <port> <megabytes> <bytes per second> <cut after>".into());
    };
    let mut behavior = Behavior::new(1, megabytes * 1024 * 1024 + 4321);
    behavior.bytes_per_second = Some(rate);
    behavior.last_modified = Some("Wed, 02 Dec 2026 10:00:00 GMT".into());
    behavior.cut_every = Some(cut).filter(|cut| *cut > 0);
    println!("sha256 {}", behavior.content.sha256());
    let len = behavior.content.len;
    println!("length {}", len);
    let server = Server::bind(&format!("127.0.0.1:{port}"), behavior)?;
    println!("ready {}", server.url("file.bin"));

    for line in std::io::stdin().lock().lines() {
        match line?.trim() {
            "stats" => {
                let requests = server.requests();
                let refused = requests.iter().filter(|r| r.status >= 400).count();
                println!(
                    "sent {} requests {} refused {refused} peak {}",
                    server.sent(),
                    requests.len(),
                    server.peak_connections()
                );
            }
            "offline" => server.change(|b| b.offline = true),
            "fast" => server.change(|b| b.bytes_per_second = Some(20_000_000)),
            "online" => server.change(|b| b.offline = false),
            "change" => {
                server.change(|b| {
                    b.content.seed = 2;
                    b.etag = Some("\"v2\"".into());
                    b.last_modified = Some("Thu, 03 Dec 2026 10:00:00 GMT".into());
                });
                println!("changed {}", Content { seed: 2, len }.sha256());
            }
            "quit" => break,
            _ => println!("unknown command"),
        }
    }
    Ok(())
}
