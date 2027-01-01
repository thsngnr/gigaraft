// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Decides what is worth telling a user who is doing something else.

use std::collections::HashSet;
use std::time::Duration;

use dm_engine::{DownloadId, Status};
use tokio::time::Instant;

use crate::entry::is_busy;

/// Many small files must not become many messages.
const PAUSE: Duration = Duration::from_secs(30);

#[derive(Debug, PartialEq, Eq)]
pub enum Notice {
    /// With the names.
    Finished(Vec<String>),
    Failed(Vec<String>),
}

/// What has happened since the user last looked at the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Unseen {
    #[default]
    Nothing,
    Finished,
    Failed,
}

#[derive(Default)]
pub struct Notices {
    busy: HashSet<DownloadId>,
    finished: Vec<String>,
    failed: Vec<String>,
    last: Option<Instant>,
    pub unseen: Unseen,
}

impl Notices {
    /// `in_front` means that the user sees the window at this moment.
    pub fn next(
        &mut self,
        list: &[(DownloadId, String, Status)],
        in_front: bool,
    ) -> Option<Notice> {
        for (_, name, status) in list.iter().filter(|(id, ..)| self.busy.contains(id)) {
            match status {
                Status::Completed => self.finished.push(name.clone()),
                Status::Failed => self.failed.push(name.clone()),
                _ => {}
            }
        }
        self.busy = list.iter().filter(|(.., s)| is_busy(*s)).map(|(id, ..)| *id).collect();
        if in_front {
            self.finished.clear();
            self.failed.clear();
            self.unseen = Unseen::Nothing;
            return None;
        }
        if !self.failed.is_empty() {
            self.unseen = Unseen::Failed;
            return Some(Notice::Failed(std::mem::take(&mut self.failed)));
        }
        let waited = self.last.is_none_or(|last| last.elapsed() >= PAUSE);
        if self.finished.is_empty() || !(waited || self.busy.is_empty()) {
            return None;
        }
        self.last = Some(Instant::now());
        if self.unseen == Unseen::Nothing {
            self.unseen = Unseen::Finished;
        }
        Some(Notice::Finished(std::mem::take(&mut self.finished)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Status::{Completed, Downloading, Failed, Paused};

    #[tokio::test(start_paused = true)]
    async fn tells_everything_once_and_not_too_often() {
        let mut notices = Notices::default();
        let mut look = |list: &[(DownloadId, Status)], in_front| {
            let list: Vec<_> = list.iter().map(|(id, s)| (*id, format!("n{id}"), *s)).collect();
            (notices.next(&list, in_front), notices.unseen)
        };
        let finished = |names: &[&str]| {
            Some(Notice::Finished(names.iter().map(|name| (*name).into()).collect()))
        };
        let all = |status| [(1, status), (2, Downloading), (3, Downloading), (4, Downloading)];
        // What was finished before is no news.
        assert_eq!(look(&[(9, Completed)], false), (None, Unseen::Nothing));
        assert_eq!(look(&all(Downloading), false), (None, Unseen::Nothing));
        assert_eq!(look(&all(Completed), false), (finished(&["n1"]), Unseen::Finished));
        assert_eq!(look(&all(Completed), false).0, None);
        let second = [(2, Completed), (3, Downloading), (4, Downloading)];
        assert_eq!(look(&second, false).0, None, "too soon");
        tokio::time::advance(PAUSE).await;
        assert_eq!(look(&second, false).0, finished(&["n2"]));
        // The last one does not have to wait, a problem neither.
        let failed = look(&[(3, Failed), (4, Downloading)], false);
        assert_eq!(failed, (Some(Notice::Failed(vec!["n3".into()])), Unseen::Failed));
        assert_eq!(look(&[(4, Completed)], false), (finished(&["n4"]), Unseen::Failed));
        assert_eq!(look(&[(4, Completed)], true), (None, Unseen::Nothing));
        // Nothing to tell if the user sees it or did it.
        look(&[(5, Downloading), (6, Downloading)], false);
        assert_eq!(look(&[(5, Completed), (6, Downloading)], true).0, None);
        assert_eq!(look(&[(5, Completed), (6, Paused)], false), (None, Unseen::Nothing));
    }
}
