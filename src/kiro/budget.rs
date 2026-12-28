//! Per-credential inference budget. Independent of credits, client keys and cache writes.
use super::session_budget;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Notify;

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    pub tpm_limit: u32,
    pub tpm_include_cache: bool,
    pub tpm_monitor_only: bool,
    pub max_concurrency: u32,
    pub session_limits: session_budget::Config,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Patch {
    pub tpm_limit: Option<u32>,
    pub tpm_include_cache: Option<bool>,
    pub tpm_monitor_only: Option<bool>,
    pub max_concurrency: Option<u32>,
    pub session_limits: Option<session_budget::Patch>,
}

impl Config {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Token and request concurrency bookkeeping only. Session tracking is independent.
    pub fn enabled(self) -> bool {
        self.tpm_limit != 0 || self.max_concurrency != 0 || self.tpm_monitor_only
    }
    pub fn apply(&mut self, patch: Patch) {
        if let Some(n) = patch.tpm_limit {
            self.tpm_limit = n;
        }
        if let Some(n) = patch.tpm_include_cache {
            self.tpm_include_cache = n;
        }
        if let Some(n) = patch.tpm_monitor_only {
            self.tpm_monitor_only = n;
        }
        if let Some(n) = patch.max_concurrency {
            self.max_concurrency = n;
        }
        if let Some(limits) = patch.session_limits {
            self.session_limits.apply(limits);
        }
    }
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub tpm_non_cache: u64,
    pub tpm_cache_read: u64,
    pub tpm_cache_write: u64,
    pub tpm_reserved: u64,
    pub budget_in_flight: u32,
    pub budget_hits: u64,
    pub session_stats: session_budget::Stats,
}

#[derive(Default, Debug)]
struct Window {
    totals: Stats,
    sessions: session_budget::Window,
    // Completed requests, not attempted or rejected requests.
    samples: VecDeque<(Instant, u64, u64, u64)>,
}
const PERIOD: Duration = Duration::from_secs(60);
impl Window {
    fn prune(&mut self, now: Instant) {
        while self
            .samples
            .front()
            .is_some_and(|s| now.saturating_duration_since(s.0) >= PERIOD)
        {
            let (_, plain, read, write) = self.samples.pop_front().unwrap();
            self.totals.tpm_non_cache -= plain;
            self.totals.tpm_cache_read -= read;
            self.totals.tpm_cache_write -= write;
        }
    }
}

#[derive(Default, Debug)]
struct Shared {
    window: Mutex<Window>,
    // Woken whenever a session slot is released so queued sessions re-check.
    released: Notify,
}

#[derive(Default, Debug, Clone)]
pub struct Meter(Arc<Shared>);

// Safety net in case a wake-up is missed. Releases normally wake waiters at once.
const RECHECK: Duration = Duration::from_secs(1);

/// Keeps the `waiting` gauge right even if the request is cancelled mid-wait.
struct Waiting<'a>(&'a Meter);

impl<'a> Waiting<'a> {
    fn start(meter: &'a Meter) -> Self {
        meter.0.window.lock().sessions.wait_started();
        Self(meter)
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.0.window.lock().sessions.wait_finished();
    }
}

#[derive(Debug)]
pub struct Permit {
    /// None：只携带 conversationId 名额，不涉及本凭据的 token / 会话预算
    meter: Option<Meter>,
    reserved: u64,
    track_tokens: bool,
    session: Option<session_budget::Key>,
    conversation: Option<super::conversation_control::Ticket>,
    active: bool,
}

impl Meter {
    #[cfg(test)]
    pub fn stats(&self) -> Stats {
        self.stats_for(Default::default())
    }

    pub fn stats_for(&self, cfg: Config) -> Stats {
        let mut w = self.0.window.lock();
        let now = Instant::now();
        w.prune(now);
        Stats {
            session_stats: w.sessions.stats(cfg.session_limits, now),
            ..w.totals
        }
    }

    #[cfg(test)]
    pub fn reserve(&self, cfg: Config, estimate: u64) -> Result<Permit, (&'static str, u64)> {
        self.admit(cfg, estimate, None)
    }

    #[cfg(test)]
    pub fn admit(
        &self,
        cfg: Config,
        estimate: u64,
        claude_session: Option<&str>,
    ) -> Result<Permit, (&'static str, u64)> {
        self.try_admit(cfg, estimate, claude_session, false)
    }

    /// Admits a request on this account. A session the account already serves
    /// waits up to `queueTimeoutSecs` for a concurrent slot. Every other refusal,
    /// and a timed-out wait, returns at once so the caller can try another account.
    pub async fn acquire(
        &self,
        cfg: Config,
        estimate: u64,
        claude_session: Option<&str>,
    ) -> Result<Permit, (&'static str, u64)> {
        let deadline = Instant::now() + cfg.session_limits.queue_timeout_secs.duration();
        let mut waiting = None;
        loop {
            let released = self.0.released.notified();
            tokio::pin!(released);
            // Register before checking so a release in between is not missed.
            released.as_mut().enable();
            match self.try_admit(cfg, estimate, claude_session, waiting.is_some()) {
                Err((session_budget::QUEUE, _)) => {
                    let now = Instant::now();
                    if now >= deadline {
                        self.0.window.lock().sessions.queue_timed_out();
                        return Err(("session_concurrent", 1));
                    }
                    waiting.get_or_insert_with(|| Waiting::start(self));
                    let _ = tokio::time::timeout((deadline - now).min(RECHECK), released).await;
                }
                other => return other,
            }
        }
    }

    fn try_admit(
        &self,
        cfg: Config,
        estimate: u64,
        claude_session: Option<&str>,
        requeue: bool,
    ) -> Result<Permit, (&'static str, u64)> {
        let mut w = self.0.window.lock();
        let now = Instant::now();
        w.prune(now);
        let t = w.totals;
        let used = t.tpm_non_cache
            + if cfg.tpm_include_cache {
                t.tpm_cache_read + t.tpm_cache_write
            } else {
                0
            };
        let limit = u64::from(cfg.tpm_limit);
        let over = if cfg.max_concurrency > 0 && t.budget_in_flight >= cfg.max_concurrency {
            Some(("concurrency", 1))
        } else if limit > 0 && used + t.tpm_reserved + estimate > limit {
            let mut need = (used + t.tpm_reserved + estimate) - limit;
            let mut wait = if estimate > limit { 60 } else { 1 };
            for &(at, plain, read, write) in &w.samples {
                need = need.saturating_sub(
                    plain
                        + if cfg.tpm_include_cache {
                            read + write
                        } else {
                            0
                        },
                );
                if need == 0 {
                    wait = (at + PERIOD).saturating_duration_since(now).as_secs() + 1;
                    break;
                }
            }
            Some(("TPM", wait))
        } else {
            None
        };
        if let Some(reason) = over {
            // A queued request re-checks repeatedly. Count it once.
            w.totals.budget_hits += u64::from(!requeue);
            if !cfg.tpm_monitor_only {
                return Err(reason);
            }
        }
        // Check and reserve under the same lock. Neither quota can leave a
        // reservation behind if the other rejects this request.
        let session = claude_session
            .map(|id| {
                if requeue {
                    w.sessions.readmit(cfg.session_limits, id, now)
                } else {
                    w.sessions.admit(cfg.session_limits, id, now)
                }
            })
            .transpose()?;
        let track_tokens = cfg.enabled();
        if track_tokens {
            w.totals.budget_in_flight += 1;
            w.totals.tpm_reserved += estimate;
        }
        Ok(Permit {
            meter: Some(self.clone()),
            reserved: estimate,
            track_tokens,
            session,
            conversation: None,
            active: true,
        })
    }
}

impl Permit {
    /// 把 conversationId 名额挂到本次请求的许可上，随许可一起在请求结束时释放。
    /// 没有名额时原样返回：关闭 conversationId 观测时调用方拿到的仍是原来的值。
    pub(crate) fn with_conversation(
        permit: Option<Self>,
        ticket: Option<super::conversation_control::Ticket>,
    ) -> Option<Self> {
        let Some(ticket) = ticket else {
            return permit;
        };
        let mut permit = permit.unwrap_or(Self {
            meter: None,
            reserved: 0,
            track_tokens: false,
            session: None,
            conversation: None,
            active: true,
        });
        permit.conversation = Some(ticket);
        Some(permit)
    }

    /// 请求即将发往上游：conversationId 准入不再在许可释放时撤销。
    pub(crate) fn commit_conversation(&mut self) {
        if let Some(ticket) = self.conversation.as_mut() {
            ticket.commit();
        }
    }

    // Called by the same accounting hook as the original usage ledger. Only settle once.
    pub fn settle(&mut self, plain: u64, read: u64, write: u64) {
        if !self.active {
            return;
        }
        self.active = false;
        // Releases the conversationId slot, if any.
        self.conversation = None;
        let Some(meter) = self.meter.as_ref() else {
            return;
        };
        let shared = &meter.0;
        let mut w = shared.window.lock();
        if self.track_tokens {
            let now = Instant::now();
            w.prune(now);
            w.totals.budget_in_flight -= 1;
            w.totals.tpm_reserved -= self.reserved;
            if plain + read + write > 0 {
                w.samples.push_back((now, plain, read, write));
                w.totals.tpm_non_cache += plain;
                w.totals.tpm_cache_read += read;
                w.totals.tpm_cache_write += write;
            }
        }
        if let Some(key) = self.session.take() {
            w.sessions.release(key);
            drop(w);
            shared.released.notify_waiters();
        }
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        self.settle(0, 0, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admission_is_atomic_per_distinct_id_and_releases_on_cancel() {
        let cfg: Config =
            serde_json::from_str(r#"{"sessionLimits":{"mode":"enforce","concurrentLimit":2}}"#)
                .unwrap();
        let meter = Meter::default();
        let barrier = Arc::new(std::sync::Barrier::new(12));
        let threads: Vec<_> = (0..12)
            .map(|i| {
                let m = meter.clone();
                let b = barrier.clone();
                std::thread::spawn(move || {
                    b.wait();
                    m.admit(cfg, 0, Some(&i.to_string())).ok()
                })
            })
            .collect();
        let permits: Vec<_> = threads
            .into_iter()
            .filter_map(|t| t.join().unwrap())
            .collect();
        assert_eq!(permits.len(), 2);
        let s = meter.stats().session_stats;
        assert_eq!((s.concurrent, s.rejected, s.new5m), (2, 10, 2));
        drop(permits);
        assert_eq!(meter.stats().session_stats.concurrent, 0);
    }

    #[test]
    fn session_limits_never_consume_or_toggle_token_limits() {
        let cfg: Config = serde_json::from_str(
            r#"{"sessionLimits":{"mode":"enforce","totalLimit":1},"tpmLimit":50,"tpmMonitorOnly":true}"#,
        ).unwrap();
        let m = Meter::default();
        let mut p = m.admit(Default::default(), 0, Some("a")).unwrap();
        p.settle(22, 3, 1);
        p.settle(22, 3, 1);
        assert_eq!(m.stats().tpm_non_cache, 0);
        assert_eq!(m.admit(cfg, 10, Some("b")).unwrap_err().0, "session_total");
        let s = m.stats();
        assert_eq!(
            (
                s.tpm_reserved,
                s.budget_in_flight,
                s.session_stats.concurrent
            ),
            (0, 0, 0)
        );
        let hard_tpm = Config {
            tpm_monitor_only: false,
            ..cfg
        };
        assert_eq!(m.admit(hard_tpm, 51, Some("b")).unwrap_err().0, "TPM");
        assert_eq!(m.stats().session_stats.rejected, 1);
        let mut p = m.admit(cfg, 30, Some("a")).unwrap();
        assert_eq!(m.stats().session_stats.concurrent, 1);
        p.settle(25, 2, 1);
        let s = m.stats();
        assert_eq!(
            (s.tpm_non_cache, s.tpm_reserved, s.session_stats.concurrent),
            (25, 0, 0)
        );
    }
    async fn until_waiting(m: &Meter, n: usize) {
        while m.stats().session_stats.waiting != n {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn known_session_waits_for_a_slot_and_new_session_does_not() {
        let cfg: Config = serde_json::from_str(
            r#"{"sessionLimits":{"mode":"enforce","concurrentLimit":1,"queueTimeoutSecs":30}}"#,
        )
        .unwrap();
        let m = Meter::default();
        drop(m.admit(cfg, 0, Some("b")).unwrap());
        let a = m.admit(cfg, 0, Some("a")).unwrap();
        assert_eq!(
            m.acquire(cfg, 0, Some("c")).await.unwrap_err(),
            ("session_concurrent", 1)
        );
        let waiter = {
            let m = m.clone();
            tokio::spawn(async move { m.acquire(cfg, 0, Some("b")).await.map(drop) })
        };
        until_waiting(&m, 1).await;
        drop(a);
        waiter.await.unwrap().unwrap();
        let s = m.stats().session_stats;
        assert_eq!(
            (
                s.queued,
                s.queue_timeouts,
                s.waiting,
                s.rejected,
                s.concurrent
            ),
            (1, 0, 0, 1, 0)
        );
    }

    #[tokio::test]
    async fn queue_timeout_and_cancellation_release_the_waiting_count() {
        let cfg: Config = serde_json::from_str(
            r#"{"sessionLimits":{"mode":"enforce","concurrentLimit":1,"queueTimeoutSecs":0}}"#,
        )
        .unwrap();
        let m = Meter::default();
        drop(m.admit(cfg, 0, Some("b")).unwrap());
        let _a = m.admit(cfg, 0, Some("a")).unwrap();
        assert_eq!(
            m.acquire(cfg, 0, Some("b")).await.unwrap_err(),
            ("session_concurrent", 1)
        );
        let long = Config {
            session_limits: serde_json::from_str(
                r#"{"mode":"enforce","concurrentLimit":1,"queueTimeoutSecs":600}"#,
            )
            .unwrap(),
            ..cfg
        };
        let waiter = {
            let m = m.clone();
            tokio::spawn(async move { m.acquire(long, 0, Some("b")).await.map(drop) })
        };
        until_waiting(&m, 1).await;
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());
        let s = m.stats().session_stats;
        assert_eq!(
            (
                s.queued,
                s.queue_timeouts,
                s.waiting,
                s.rejected,
                s.concurrent
            ),
            (2, 1, 0, 1, 1)
        );
    }

    #[test]
    fn concurrent_reservations_are_atomic_and_cancel_safe() {
        let cfg = Config {
            tpm_limit: 100,
            ..Default::default()
        };
        let meter = Meter::default();
        let barrier = Arc::new(std::sync::Barrier::new(12));
        let tasks: Vec<_> = (0..12)
            .map(|_| {
                let m = meter.clone();
                let b = barrier.clone();
                std::thread::spawn(move || {
                    b.wait();
                    m.reserve(cfg, 25).ok()
                })
            })
            .collect();
        let permits: Vec<_> = tasks
            .into_iter()
            .filter_map(|t| t.join().unwrap())
            .collect();
        assert_eq!(permits.len(), 4);
        assert_eq!(meter.stats().tpm_reserved, 100);
        drop(permits);
        assert_eq!(meter.stats().budget_in_flight, 0);
        assert_eq!(meter.stats().tpm_reserved, 0);
    }
    #[test]
    fn settlement_and_expiration() {
        let cfg = Config {
            tpm_limit: 100,
            ..Default::default()
        };
        let m = Meter::default();
        let mut p = m.reserve(cfg, 90).unwrap();
        p.settle(30, 50, 10);
        p.settle(30, 50, 10);
        let stats = m.stats();
        assert_eq!(
            (
                stats.tpm_non_cache,
                stats.tpm_cache_read,
                stats.tpm_cache_write
            ),
            (30, 50, 10)
        );
        assert!(m.reserve(cfg, 70).is_ok());
        assert!(
            m.reserve(
                Config {
                    tpm_include_cache: true,
                    ..cfg
                },
                11
            )
            .is_err()
        );
        assert!(m.reserve(cfg, 71).is_err());
        let mut w = m.0.window.lock();
        let time = w.samples.front().unwrap().0;
        w.prune(time + Duration::from_secs(59));
        assert_eq!(w.totals.tpm_non_cache, 30);
        w.prune(time + PERIOD);
        assert_eq!(
            w.totals.tpm_non_cache + w.totals.tpm_cache_read + w.totals.tpm_cache_write,
            0
        );
    }
    #[test]
    fn monitor_only_does_not_reject_and_patch_preserves_other_settings() {
        let mut cfg = Config {
            max_concurrency: 1,
            tpm_limit: 1,
            tpm_monitor_only: true,
            ..Default::default()
        };
        let m = Meter::default();
        let _first = m.reserve(cfg, 2).unwrap();
        let _second = m.reserve(cfg, 2).unwrap();
        assert_eq!(m.stats().budget_hits, 2);
        cfg.apply(serde_json::from_str(r#"{"tpmMonitorOnly":false,"tpmLimit":0}"#).unwrap());
        assert_eq!(cfg.max_concurrency, 1);
        assert_eq!(m.reserve(cfg, 0).unwrap_err().0, "concurrency");
        assert!(!Config::default().enabled());
    }
}
