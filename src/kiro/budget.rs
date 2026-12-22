//! Per-credential inference budget. Independent of credits, client keys and cache writes.
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Config {
    pub tpm_limit: u32,
    pub tpm_include_cache: bool,
    pub tpm_monitor_only: bool,
    pub max_concurrency: u32,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Patch {
    pub tpm_limit: Option<u32>,
    pub tpm_include_cache: Option<bool>,
    pub tpm_monitor_only: Option<bool>,
    pub max_concurrency: Option<u32>,
}

impl Config {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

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
}

#[derive(Default, Debug)]
struct Window {
    totals: Stats,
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

#[derive(Default, Debug, Clone)]
pub struct Meter(Arc<Mutex<Window>>);

#[derive(Debug)]
pub struct Permit {
    meter: Meter,
    reserved: u64,
    active: bool,
}

impl Meter {
    pub fn stats(&self) -> Stats {
        let mut w = self.0.lock();
        w.prune(Instant::now());
        w.totals
    }

    pub fn reserve(&self, cfg: Config, estimate: u64) -> Result<Permit, (&'static str, u64)> {
        let mut w = self.0.lock();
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
            w.totals.budget_hits += 1;
            if !cfg.tpm_monitor_only {
                return Err(reason);
            }
        }
        w.totals.budget_in_flight += 1;
        w.totals.tpm_reserved += estimate;
        Ok(Permit {
            meter: self.clone(),
            reserved: estimate,
            active: true,
        })
    }
}

impl Permit {
    // Called by the same accounting hook as the original usage ledger. Only settle once.
    pub fn settle(&mut self, plain: u64, read: u64, write: u64) {
        if !self.active {
            return;
        }
        let mut w = self.meter.0.lock();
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
        self.active = false;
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
        let mut w = m.0.lock();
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
