// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! What the user has decided about the queue. Kept by the service, because downloads go on
//! without a window.

use std::io::Write;
use std::path::{Path, PathBuf};

use dm_engine::{Hours, Rules};
use serde::{Deserialize, Serialize};

use crate::protocol::Failure;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Decisions {
    pub max_active: usize,
    /// Bytes per second.
    pub speed_limit: Option<u64>,
    pub hours: Option<Period>,
    pub keep_awake: bool,
    /// Tell the user when something is finished or needs them.
    pub notify: bool,
}

/// In minutes after midnight, local time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Period {
    pub from: u16,
    pub to: u16,
    /// Bytes per second at other times. Nothing is downloaded then if it is missing.
    pub otherwise: Option<u64>,
}

impl Default for Decisions {
    fn default() -> Self {
        let Rules { max_active, keep_awake, .. } = Rules::default();
        Self { max_active, speed_limit: None, hours: None, keep_awake, notify: true }
    }
}

impl Decisions {
    /// The usual ones if nothing was decided. A damaged file must not remove the limits, so
    /// there is a second one.
    pub fn load(folder: &Path) -> Self {
        let read = |place: PathBuf| {
            let found: Option<Self> = serde_json::from_slice(&std::fs::read(place).ok()?).ok();
            found.filter(Self::is_valid)
        };
        read(place(folder)).or_else(|| read(copy(folder))).unwrap_or_default()
    }

    pub fn save(&self, folder: &Path) -> Result<(), Failure> {
        let draft = place(folder).with_extension("new");
        let write = || {
            let mut file = std::fs::File::create(&draft)?;
            file.write_all(&serde_json::to_vec_pretty(self)?)?;
            file.sync_all()?;
            drop(file);
            std::fs::copy(&draft, copy(folder))?;
            std::fs::rename(&draft, place(folder))
        };
        write().map_err(|error| Failure { kind: "not-saved", detail: error.to_string() })
    }

    pub fn is_valid(&self) -> bool {
        // Slower than this looks like a broken connection.
        let speed = |limit: Option<u64>| limit.is_none_or(|limit| limit >= 50_000);
        let hours = self
            .hours
            .as_ref()
            .is_none_or(|hours| hours.from < 1440 && hours.to < 1440 && speed(hours.otherwise));
        (1..=10).contains(&self.max_active) && speed(self.speed_limit) && hours
    }

    pub fn rules(&self) -> Rules {
        Rules {
            max_active: self.max_active,
            bytes_per_second: self.speed_limit,
            hours: self.hours.as_ref().map(|hours| Hours {
                from: hours.from,
                to: hours.to,
                otherwise: hours.otherwise,
            }),
            keep_awake: self.keep_awake,
            ..Rules::default()
        }
    }
}

fn place(folder: &Path) -> PathBuf {
    folder.join("rules.json")
}

fn copy(folder: &Path) -> PathBuf {
    folder.join("rules.copy.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_file_does_not_remove_the_limits() {
        let folder = std::env::temp_dir().join(format!("dm-rules-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(Decisions::load(&folder), Decisions::default());
        let rules = Decisions { speed_limit: Some(100_000), notify: false, ..Default::default() };
        assert!(rules.save(&folder).is_ok());
        assert_eq!(Decisions::load(&folder), rules);
        for damaged in ["", "{\"maxActive\": 0}"] {
            std::fs::write(place(&folder), damaged).unwrap();
            assert_eq!(Decisions::load(&folder), rules);
        }
        std::fs::remove_dir_all(folder).unwrap();
    }
}
