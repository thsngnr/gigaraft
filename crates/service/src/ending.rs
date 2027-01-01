// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Turning the computer off after the last download, if the user asked for it.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use dm_engine::{DownloadId, Status};
use tokio::time::Instant;

/// Enough to notice it and to change one's mind.
const NOTICE: Duration = Duration::from_secs(60);

/// Never saved: it is meant for the downloads of today.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ending {
    #[default]
    StayOn,
    TurnOff,
    /// Everything is finished. The computer turns off at this time.
    Soon(Instant),
}

pub struct Watch {
    busy: HashSet<DownloadId>,
    /// For tests: this file is created instead, and after a shorter time.
    rehearsal: Option<PathBuf>,
}

impl Watch {
    pub fn new() -> Self {
        let rehearsal = std::env::var_os("DM_REHEARSAL").map(Into::into);
        Self { busy: HashSet::new(), rehearsal }
    }

    /// What follows from the present state of all files. `if_idle` does what it is given only
    /// if nothing has begun since `list` was made.
    pub fn next(
        &mut self,
        ending: Ending,
        list: impl Iterator<Item = (DownloadId, Status)> + Clone,
        if_idle: impl FnOnce(&dyn Fn()) -> bool,
    ) -> Ending {
        let busy = list.clone().filter(|(_, status)| crate::entry::is_busy(*status));
        let busy: HashSet<_> = busy.map(|(id, _)| id).collect();
        let before = std::mem::replace(&mut self.busy, busy);
        // Pausing or removing one of the last does not mean that the user has left.
        let ended = |id: &DownloadId| {
            let now = list.clone().find(|(other, _)| other == id);
            matches!(now, Some((_, Status::Completed | Status::Failed)))
        };
        match ending {
            Ending::TurnOff
                if self.busy.is_empty() && !before.is_empty() && before.iter().all(ended) =>
            {
                let notice = if self.rehearsal.is_some() { NOTICE / 20 } else { NOTICE };
                Ending::Soon(Instant::now() + notice)
            }
            Ending::Soon(_) if !self.busy.is_empty() => Ending::TurnOff,
            Ending::Soon(at) if Instant::now() >= at => {
                let turn_off = || {
                    // If Windows refuses, the computer simply stays on.
                    let _ = match &self.rehearsal {
                        Some(file) => std::fs::File::create_new(file).map(|_| ()),
                        None => dm_engine::turn_off(),
                    };
                };
                if if_idle(&turn_off) { Ending::StayOn } else { Ending::TurnOff }
            }
            same => same,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn only_the_end_of_the_last_download_counts() {
        use Status::{Completed, Downloading, Failed, Paused, Waiting};
        let file = std::env::temp_dir().join(format!("dm-ending-{}", std::process::id()));
        let mut watch = Watch { busy: HashSet::new(), rehearsal: Some(file.clone()) };
        let idle = std::cell::Cell::new(true);
        let mut look = |ending, list: &[(DownloadId, Status)]| {
            watch.next(ending, list.iter().copied(), |act| {
                if idle.get() {
                    act();
                }
                idle.get()
            })
        };
        let on = Ending::TurnOff;
        assert_eq!(look(on, &[(1, Completed), (2, Downloading), (3, Waiting)]), on);
        assert_eq!(look(on, &[(1, Completed), (2, Completed), (3, Waiting)]), on);
        assert_eq!(look(on, &[(1, Completed), (2, Completed), (3, Paused)]), on);
        assert_eq!(look(on, &[(1, Completed), (2, Downloading), (3, Downloading)]), on);
        // One ended by itself, but the user has just stopped the other one.
        assert_eq!(look(on, &[(1, Completed), (2, Failed), (3, Paused)]), on);
        assert_eq!(look(on, &[(1, Completed), (2, Completed), (3, Downloading)]), on);
        let soon = look(on, &[(1, Completed), (2, Completed), (3, Failed)]);
        assert!(matches!(soon, Ending::Soon(_)), "{soon:?}");
        // A new download in the last moment.
        assert_eq!(look(soon, &[(4, Downloading)]), on);
        let soon = look(on, &[(4, Completed)]);
        assert_eq!(look(soon, &[(4, Completed)]), soon);
        assert!(!file.exists());
        tokio::time::advance(NOTICE).await;
        // Something began after the list was made.
        idle.set(false);
        assert_eq!(look(soon, &[(4, Completed)]), on);
        assert!(!file.exists());
        idle.set(true);
        assert_eq!(look(soon, &[(4, Completed)]), Ending::StayOn);
        std::fs::remove_file(file).unwrap();
        assert_eq!(look(Ending::StayOn, &[(4, Downloading)]), Ending::StayOn);
        assert_eq!(look(Ending::StayOn, &[(4, Completed)]), Ending::StayOn);
    }
}
