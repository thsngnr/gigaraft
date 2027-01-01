// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! One speed limit for everything that is being downloaded.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

pub(crate) struct Limiter(Mutex<State>);

struct State {
    rate: Option<u64>,
    /// When the bytes accepted so far have been "paid for".
    next: Instant,
}

impl Limiter {
    pub fn new() -> Self {
        Self(Mutex::new(State { rate: None, next: Instant::now() }))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set(&self, rate: Option<u64>) {
        let mut state = self.state();
        if state.rate != rate {
            *state = State { rate, next: Instant::now() };
        }
    }

    /// Whether the limit, and not the connection, is what holds the downloads back.
    pub fn is_holding_back(&self) -> bool {
        let state = self.state();
        state.rate.is_some() && state.next > Instant::now()
    }

    /// Accounts for bytes that have arrived and says how long to wait before reading more.
    /// Not reading makes Windows slow the sender down.
    pub fn arrived(&self, bytes: usize) -> Duration {
        let mut state = self.state();
        let Some(rate) = state.rate else { return Duration::ZERO };
        let now = Instant::now();
        let cost = Duration::from_secs_f64(bytes as f64 / rate.max(1) as f64);
        state.next = state.next.max(now) + cost;
        state.next - now
    }
}
