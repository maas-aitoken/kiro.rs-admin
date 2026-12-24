//! Per-credential Claude session accounting. The caller holds the budget meter lock.
//! The rolling windows are independent of the sticky routing cache.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::time::{Duration, Instant};

const DAY: u32 = 86_400;
const CAPACITY: usize = 65_536;
const MAX_QUEUE_SECS: u16 = 600;
pub(super) type Key = [u8; 16];
/// A session this account already serves found every concurrent slot taken.
/// The caller waits for a slot instead of moving the session elsewhere.
pub(super) const QUEUE: &str = "session_queue";

#[derive(Debug, Copy, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    #[default]
    Off,
    Monitor,
    Enforce,
}

#[derive(Debug, Copy, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "u32")]
pub struct Seconds(u32);

impl TryFrom<u32> for Seconds {
    type Error = &'static str;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        match value {
            1..=DAY => Ok(Self(value)),
            _ => Err("session window must be between 1 and 86400 seconds"),
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "u16")]
pub struct QueueSecs(u16);

impl TryFrom<u16> for QueueSecs {
    type Error = &'static str;

    fn try_from(value: u16) -> Result<Self, Self::Error> {
        if value <= MAX_QUEUE_SECS {
            Ok(Self(value))
        } else {
            Err("session queue timeout must be between 0 and 600 seconds")
        }
    }
}

impl QueueSecs {
    pub fn duration(self) -> Duration {
        Duration::from_secs(self.0.into())
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    pub mode: Mode,
    pub total_limit: u16,
    pub active_limit: u16,
    pub active_window_secs: Seconds,
    pub new_limit: u16,
    pub new_window_secs: Seconds,
    pub concurrent_limit: u16,
    /// How long a known session waits for a concurrent slot. 0 = no waiting.
    pub queue_timeout_secs: QueueSecs,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            mode: Mode::Off,
            total_limit: 0,
            active_limit: 0,
            active_window_secs: Seconds(3600),
            new_limit: 0,
            new_window_secs: Seconds(300),
            concurrent_limit: 0,
            queue_timeout_secs: QueueSecs(30),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Patch {
    mode: Option<Mode>,
    total_limit: Option<u16>,
    active_limit: Option<u16>,
    active_window_secs: Option<Seconds>,
    new_limit: Option<u16>,
    new_window_secs: Option<Seconds>,
    concurrent_limit: Option<u16>,
    queue_timeout_secs: Option<QueueSecs>,
}

impl Config {
    pub fn apply(&mut self, p: Patch) {
        self.mode = p.mode.unwrap_or(self.mode);
        self.total_limit = p.total_limit.unwrap_or(self.total_limit);
        self.active_limit = p.active_limit.unwrap_or(self.active_limit);
        self.active_window_secs = p.active_window_secs.unwrap_or(self.active_window_secs);
        self.new_limit = p.new_limit.unwrap_or(self.new_limit);
        self.new_window_secs = p.new_window_secs.unwrap_or(self.new_window_secs);
        self.concurrent_limit = p.concurrent_limit.unwrap_or(self.concurrent_limit);
        self.queue_timeout_secs = p.queue_timeout_secs.unwrap_or(self.queue_timeout_secs);
    }
}

#[derive(Debug, Copy, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub total24h: usize,
    pub active15m: usize,
    pub active60m: usize,
    pub active: usize,
    pub new5m: usize,
    pub new15m: usize,
    pub new_in_window: usize,
    pub concurrent: usize,
    pub in_flight_requests: usize,
    pub peak_concurrent: usize,
    pub peak_requests: usize,
    pub total_hits: u64,
    pub active_hits: u64,
    pub new_hits: u64,
    pub concurrent_hits: u64,
    pub would_block: u64,
    pub rejected: u64,
    pub evictions: u64,
    /// Requests of known sessions that had to wait for a concurrent slot.
    pub queued: u64,
    pub queue_timeouts: u64,
    /// Requests waiting right now.
    pub waiting: usize,
}

#[derive(Debug, Default)]
pub(super) struct Window {
    last: HashMap<Key, Instant>,
    recent: BTreeSet<(Instant, Key)>,
    first: VecDeque<Instant>,
    running: HashMap<Key, usize>,
    counters: Stats,
}

fn within(now: Instant, then: Instant, seconds: u32) -> bool {
    now.saturating_duration_since(then) < Duration::from_secs(seconds.into())
}

fn remaining(now: Instant, then: Instant, seconds: u32) -> u64 {
    (u64::from(seconds))
        .saturating_sub(now.saturating_duration_since(then).as_secs())
        .max(1)
}

impl Window {
    fn prune(&mut self, now: Instant) {
        while self
            .recent
            .first()
            .is_some_and(|(t, _)| !within(now, *t, DAY))
        {
            self.remove_oldest();
        }
        while self.first.front().is_some_and(|t| !within(now, *t, DAY)) {
            self.first.pop_front();
        }
    }

    fn remove_oldest(&mut self) {
        if let Some((_, key)) = self.recent.pop_first() {
            self.last.remove(&key);
        }
    }

    fn active(&self, now: Instant, secs: u32) -> usize {
        self.recent
            .iter()
            .rev()
            .take_while(|(t, _)| within(now, *t, secs))
            .count()
    }

    fn new_count(&self, now: Instant, secs: u32) -> usize {
        self.first.len() - self.first.partition_point(|t| !within(now, *t, secs))
    }

    pub fn stats(&mut self, cfg: Config, now: Instant) -> Stats {
        self.prune(now);
        let active15m = self.active(now, 900);
        let active60m = self.active(now, 3600);
        Stats {
            total24h: self.last.len(),
            active15m,
            active60m,
            active: match cfg.active_window_secs.0 {
                900 => active15m,
                3600 => active60m,
                DAY => self.last.len(),
                secs => self.active(now, secs),
            },
            new5m: self.new_count(now, 300),
            new15m: self.new_count(now, 900),
            new_in_window: self.new_count(now, cfg.new_window_secs.0),
            concurrent: self.running.len(),
            ..self.counters
        }
    }

    // The rules only gate sessions this account has not seen in 24 hours, so a
    // limit never pushes a running conversation onto another account. A known
    // session that finds every concurrent slot taken gets QUEUE and waits.
    // The Nth most recent distinct ID must age out to make room, even if the
    // operator just lowered a limit. No history is refreshed by a rejection.
    // `count` is false while a queued request re-checks, so each request is
    // counted once.
    fn admission_error(
        &mut self,
        cfg: Config,
        now: Instant,
        key: Key,
        count: bool,
    ) -> Option<(&'static str, u64)> {
        let known = self.last.contains_key(&key);
        let mut error = None;
        let mut hit = |reason, wait| {
            if error.is_none_or(|(_, prev)| wait > prev) {
                error = Some((reason, wait));
            }
        };
        if !known
            && cfg.total_limit > 0
            && self.last.len() >= usize::from(cfg.total_limit)
            && let Some((t, _)) = self
                .recent
                .iter()
                .nth_back(usize::from(cfg.total_limit) - 1)
        {
            self.counters.total_hits += u64::from(count);
            hit("session_total", remaining(now, *t, DAY));
        }
        let secs = cfg.active_window_secs.0;
        if !known
            && cfg.active_limit > 0
            && self.last.len() >= usize::from(cfg.active_limit)
            && let Some((t, _)) = self
                .recent
                .iter()
                .nth_back(usize::from(cfg.active_limit) - 1)
            && within(now, *t, secs)
        {
            self.counters.active_hits += u64::from(count);
            hit("session_active", remaining(now, *t, secs));
        }
        let secs = cfg.new_window_secs.0;
        if !known
            && cfg.new_limit > 0
            && let Some(i) = self.first.len().checked_sub(usize::from(cfg.new_limit))
            && within(now, self.first[i], secs)
        {
            self.counters.new_hits += u64::from(count);
            hit("session_new", remaining(now, self.first[i], secs));
        }
        if cfg.concurrent_limit > 0
            && !self.running.contains_key(&key)
            && self.running.len() >= usize::from(cfg.concurrent_limit)
        {
            self.counters.concurrent_hits += u64::from(count);
            hit(if known { QUEUE } else { "session_concurrent" }, 1);
        }
        error
    }

    pub fn admit(
        &mut self,
        cfg: Config,
        id: &str,
        now: Instant,
    ) -> Result<Key, (&'static str, u64)> {
        self.check_in(cfg, id, now, false)
    }

    /// Re-check of a request that already got QUEUE. Hit counters are not
    /// incremented again.
    pub fn readmit(
        &mut self,
        cfg: Config,
        id: &str,
        now: Instant,
    ) -> Result<Key, (&'static str, u64)> {
        self.check_in(cfg, id, now, true)
    }

    pub fn wait_started(&mut self) {
        self.counters.waiting += 1;
    }

    pub fn wait_finished(&mut self) {
        self.counters.waiting -= 1;
    }

    pub fn queue_timed_out(&mut self) {
        self.counters.queue_timeouts += 1;
        self.counters.rejected += 1;
    }

    fn check_in(
        &mut self,
        cfg: Config,
        id: &str,
        now: Instant,
        requeue: bool,
    ) -> Result<Key, (&'static str, u64)> {
        let key: Key = Sha256::digest(id.as_bytes())[..16].try_into().unwrap();
        self.prune(now);
        if cfg.mode != Mode::Off
            && let Some(reason) = self.admission_error(cfg, now, key, !requeue)
        {
            if cfg.mode == Mode::Enforce {
                if reason.0 == QUEUE {
                    self.counters.queued += u64::from(!requeue);
                } else {
                    self.counters.rejected += 1;
                }
                return Err(reason);
            }
            self.counters.would_block += 1;
        }
        if let Some(&prev) = self.last.get(&key) {
            self.recent.remove(&(prev, key));
        } else {
            // Bound memory in observation mode without imposing an implicit limit.
            if self.last.len() >= CAPACITY {
                self.remove_oldest();
                self.counters.evictions += 1;
            }
            if self.first.len() >= CAPACITY {
                self.first.pop_front();
            }
            self.first.push_back(now);
        }
        self.last.insert(key, now);
        self.recent.insert((now, key));
        *self.running.entry(key).or_default() += 1;
        self.counters.in_flight_requests += 1;
        self.counters.peak_concurrent = self.counters.peak_concurrent.max(self.running.len());
        self.counters.peak_requests = self
            .counters
            .peak_requests
            .max(self.counters.in_flight_requests);
        Ok(key)
    }

    pub fn release(&mut self, key: Key) {
        if let Some(count) = self.running.get_mut(&key) {
            self.counters.in_flight_requests -= 1;
            *count -= 1;
            if *count == 0 {
                self.running.remove(&key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> Config {
        Config {
            mode: Mode::Enforce,
            ..Default::default()
        }
    }

    #[test]
    fn rolling_total_uses_last_activity_not_lifetime_or_first_seen() {
        let mut w = Window::default();
        let cfg = Config {
            total_limit: 1,
            ..limits()
        };
        let now = Instant::now();
        let at = |s| now + Duration::from_secs(s);
        for t in [0, 600] {
            let key = w.admit(cfg, "a", at(t)).unwrap();
            w.release(key);
        }
        assert_eq!(w.admit(cfg, "b", at(86400)), Err(("session_total", 600)));
        let s = w.stats(cfg, at(86400));
        assert_eq!((s.total24h, s.total_hits, s.rejected), (1, 1, 1));
        assert!(w.admit(cfg, "b", at(87000)).is_ok());
        assert_eq!(w.stats(cfg, at(87000)).total24h, 1);
    }

    #[test]
    fn lowered_total_limit_waits_for_enough_slots_and_keeps_old_sessions() {
        let mut w = Window::default();
        let now = Instant::now();
        let at = |s| now + Duration::from_secs(s);
        for (s, id) in [(0, "a"), (5, "b"), (8, "c")] {
            let key = w.admit(Config::default(), id, at(s)).unwrap();
            w.release(key);
        }
        let cfg = Config {
            total_limit: 2,
            ..limits()
        };
        assert_eq!(w.admit(cfg, "d", at(12)), Err(("session_total", 86393)));
        assert!(w.admit(cfg, "c", at(13)).is_ok());
        assert_eq!(w.admit(cfg, "d", at(86400)), Err(("session_total", 5)));
        assert!(w.admit(cfg, "d", at(86405)).is_ok());
    }

    #[test]
    fn rolling_new_counts_first_acceptance_and_handles_window_edits() {
        let mut w = Window::default();
        let mut cfg = Config {
            new_limit: 1,
            new_window_secs: Seconds(60),
            ..limits()
        };
        let now = Instant::now();
        let at = |s| now + Duration::from_secs(s);
        for t in [0, 59] {
            let key = w.admit(cfg, "a", at(t)).unwrap();
            w.release(key);
        }
        assert_eq!(w.admit(cfg, "b", at(59)), Err(("session_new", 1)));
        let key = w.admit(cfg, "b", at(60)).unwrap();
        w.release(key);
        cfg.new_window_secs = Seconds(600);
        let s = w.stats(cfg, at(300));
        assert_eq!((s.new5m, s.new15m, s.new_in_window), (1, 2, 2));
        assert_eq!(w.admit(cfg, "c", at(300)), Err(("session_new", 360)));
        assert_eq!(w.stats(cfg, at(900)).new15m, 1);
        assert!(w.admit(cfg, "c", at(901)).is_ok());
        assert_eq!(w.stats(cfg, at(901)).active15m, 3);
    }

    #[test]
    fn known_sessions_skip_active_limit_and_are_not_new() {
        let mut w = Window::default();
        let now = Instant::now();
        let cfg = Config {
            active_limit: 1,
            active_window_secs: Seconds(10),
            ..limits()
        };
        let at = |s| now + Duration::from_secs(s);
        let first = w.admit(cfg, "a", now).unwrap();
        w.release(first);
        assert_eq!(w.admit(cfg, "b", at(4)), Err(("session_active", 6)));
        let second = w.admit(cfg, "b", at(10)).unwrap();
        w.release(second);
        // "a" idled past the window. It is known here, so it keeps this account.
        assert_eq!(w.admit(cfg, "c", at(11)), Err(("session_active", 9)));
        let back = w.admit(cfg, "a", at(11)).unwrap();
        w.release(back);
        let s = w.stats(cfg, at(11));
        assert_eq!(
            (s.active, s.new5m, s.active60m, s.active_hits, s.rejected),
            (2, 2, 2, 2, 2)
        );
        assert_eq!(w.stats(cfg, at(3611)).active60m, 0);
    }

    #[test]
    fn known_sessions_queue_for_concurrency_and_count_once() {
        let mut w = Window::default();
        let cfg = Config {
            total_limit: 1,
            new_limit: 1,
            concurrent_limit: 1,
            ..limits()
        };
        let now = Instant::now();
        let a = w.admit(cfg, "a", now).unwrap();
        w.release(a);
        let b = w.admit(Config::default(), "b", now).unwrap();
        // "a" is over every limit but known here: it waits instead of moving.
        assert_eq!(w.admit(cfg, "a", now), Err((QUEUE, 1)));
        assert_eq!(w.readmit(cfg, "a", now), Err((QUEUE, 1)));
        let s = w.stats(cfg, now);
        assert_eq!(
            (s.queued, s.concurrent_hits, s.rejected, s.total_hits),
            (1, 1, 0, 0)
        );
        w.release(b);
        let a = w.readmit(cfg, "a", now).unwrap();
        w.release(a);
        let s = w.stats(cfg, now);
        assert_eq!((s.queued, s.concurrent_hits, s.concurrent), (1, 1, 0));
    }

    #[test]
    fn monitoring_is_independent_and_concurrency_is_reference_counted() {
        let mut w = Window::default();
        let cfg = Config {
            concurrent_limit: 1,
            ..Default::default()
        };
        let now = Instant::now();
        let a = w.admit(cfg, "a", now).unwrap();
        let a2 = w.admit(cfg, "a", now).unwrap();
        let b = w.admit(cfg, "b", now).unwrap();
        let s = w.stats(cfg, now);
        assert_eq!(
            (s.concurrent, s.in_flight_requests, s.concurrent_hits),
            (2, 3, 0)
        );
        w.release(b);
        let monitor = Config {
            mode: Mode::Monitor,
            ..cfg
        };
        let c = w.admit(monitor, "c", now).unwrap();
        w.release(c);
        w.release(a);
        let hard = Config {
            mode: Mode::Enforce,
            ..cfg
        };
        // "c" is known here and waits. A new ID is refused outright.
        assert_eq!(w.admit(hard, "c", now), Err((QUEUE, 1)));
        assert_eq!(w.admit(hard, "d", now), Err(("session_concurrent", 1)));
        let s = w.stats(cfg, now);
        assert_eq!(
            (
                s.concurrent_hits,
                s.would_block,
                s.rejected,
                s.queued,
                s.concurrent
            ),
            (3, 1, 1, 1, 1)
        );
        w.release(a2);
        assert!(w.readmit(hard, "c", now).is_ok());
        assert_eq!(w.stats(hard, now).new5m, 3);
    }

    #[test]
    fn simultaneous_rules_return_longest_wait_and_count_one_rejection() {
        let mut w = Window::default();
        let cfg = Config {
            total_limit: 1,
            active_limit: 1,
            concurrent_limit: 1,
            new_limit: 1,
            ..limits()
        };
        let now = Instant::now();
        assert!(w.admit(cfg, "a", now).is_ok());
        assert_eq!(w.admit(cfg, "b", now), Err(("session_total", 86400)));
        let s = w.stats(cfg, now);
        assert_eq!(
            (
                s.new_hits,
                s.total_hits,
                s.active_hits,
                s.concurrent_hits,
                s.rejected
            ),
            (1, 1, 1, 1, 1)
        );
        assert_eq!((s.total24h, s.new5m, s.in_flight_requests), (1, 1, 1));
    }
}
