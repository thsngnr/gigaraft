// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! What the queue is allowed to do, and when.

use windows_sys::Win32::System::SystemInformation::GetLocalTime;

/// Applies to downloads that were put in the queue. `Engine::start` ignores the hours.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rules {
    /// How many downloads may run at the same time.
    pub max_active: usize,
    /// Shared by all downloads. `None` means unlimited.
    pub bytes_per_second: Option<u64>,
    pub hours: Option<Hours>,
    /// A download that stays below this speed lets the next one in the queue go first.
    pub yield_below: Option<u64>,
    /// Do not let Windows go to sleep while there is something to download.
    pub keep_awake: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            max_active: 3,
            bytes_per_second: None,
            hours: None,
            yield_below: Some(10_000),
            keep_awake: true,
        }
    }
}

/// A daily period in local time, in minutes after midnight. It may span midnight.
/// Equal values mean the whole day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hours {
    pub from: u16,
    pub to: u16,
    /// Speed limit at other times. `None` means that nothing is downloaded then.
    pub otherwise: Option<u64>,
}

impl Hours {
    fn contains(&self, minute: u16) -> bool {
        if self.from < self.to {
            (self.from..self.to).contains(&minute)
        } else {
            minute >= self.from || minute < self.to
        }
    }
}

impl Rules {
    /// When the queue continues, if it rests at this minute of the day.
    pub fn opens_at(&self, minute: u16) -> Option<u16> {
        self.hours.filter(|_| !self.at(minute).0).map(|hours| hours.from)
    }

    /// Whether the queue may run at this minute of the day, and how fast.
    pub(crate) fn at(&self, minute: u16) -> (bool, Option<u64>) {
        match self.hours {
            Some(hours) if !hours.contains(minute) => match hours.otherwise {
                Some(slow) => {
                    (true, Some(self.bytes_per_second.map_or(slow, |limit| limit.min(slow))))
                }
                None => (false, self.bytes_per_second),
            },
            _ => (true, self.bytes_per_second),
        }
    }
}

/// The time of day in the unit that `Hours` uses.
pub fn local_minute() -> u16 {
    // SAFETY: the structure is plain data that the call fills in.
    let now = unsafe {
        let mut now = std::mem::zeroed();
        GetLocalTime(&mut now);
        now
    };
    now.wHour * 60 + now.wMinute
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hours_may_span_midnight() {
        let at = |from, to, minute| Hours { from, to, otherwise: None }.contains(minute);
        assert!(at(60, 480, 60) && at(60, 480, 479));
        assert!(!at(60, 480, 59) && !at(60, 480, 480));
        assert!(at(1380, 420, 1380) && at(1380, 420, 0) && at(1380, 420, 419));
        assert!(!at(1380, 420, 420) && !at(1380, 420, 1379));
        assert!(at(600, 600, 0) && at(600, 600, 600));
    }

    #[test]
    fn other_times_are_closed_or_slow() {
        let mut rules = Rules { bytes_per_second: Some(500), ..Rules::default() };
        rules.hours = Some(Hours { from: 60, to: 480, otherwise: None });
        assert_eq!(rules.at(100), (true, Some(500)));
        assert!(!rules.at(600).0);
        assert_eq!((rules.opens_at(600), rules.opens_at(100)), (Some(60), None));
        rules.hours = Some(Hours { from: 60, to: 480, otherwise: Some(100) });
        assert_eq!(rules.at(600), (true, Some(100)));
        rules.hours = Some(Hours { from: 60, to: 480, otherwise: Some(900) });
        assert_eq!(rules.at(600), (true, Some(500)));
    }
}
