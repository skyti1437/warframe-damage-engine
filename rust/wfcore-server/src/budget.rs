use serde_json::{Map, Value};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) const EXHAUSTED: &str = "compute_budget_exhausted";

/// Cancellation and final result publication compete for one terminal transition.
#[derive(Default)]
pub(crate) struct RequestSignal {
    state: AtomicU8,
    #[cfg(test)]
    pub after_charge: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl RequestSignal {
    pub fn cancel(&self) -> bool {
        self.state.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }
    fn cancelled(&self) -> bool { self.state.load(Ordering::Acquire) == 1 }
}

/// Owned by the request. Every solver pass, including recursive solves, borrows this allowance.
pub(crate) struct ComputeBudget {
    pub started: Instant,
    pub seconds: f64,
    pub deadline: Instant,
    remaining: AtomicUsize,
    signal: Arc<RequestSignal>,
    pub threads: usize,
    pub stats: Option<BatchStats>,
}

impl ComputeBudget {
    #[cfg(test)]
    pub fn new(started: Instant, fields: &Map<String, Value>) -> Result<Self, String> {
        Self::configured(started, fields, 1, usize::MAX, Arc::default(), false)
    }

    pub fn configured(started: Instant, fields: &Map<String, Value>, threads: usize,
        quota_limit: usize, signal: Arc<RequestSignal>, build_search: bool) -> Result<Self, String> {
        let profile = fields.get("profile").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase();
        let (cap, quota) = match (profile.as_str(), build_search) {
            ("ultra", _) => (35.0, 80_000), ("fast", _) => (60.0, 300_000),
            ("deep" | "full", _) => (240.0, 1_200_000),
            ("" | "standard", true) => (600.0, 600_000),
            _ => (120.0, 600_000),
        };
        let seconds = match fields.get("_searchBudgetSeconds") {
            None => cap,
            Some(value) => value.as_f64().filter(|n| n.is_finite() && *n > 0.0)
                .ok_or("_searchBudgetSeconds must be a finite positive number")?.min(cap),
        };
        Ok(Self { started, seconds, deadline: started + Duration::from_secs_f64(seconds),
            remaining: AtomicUsize::new(quota.min(quota_limit)), signal, threads,
            stats: (std::env::var("WF_OPTIMIZE_STATS").as_deref() == Ok("1")).then(|| BatchStats {
                quota: quota.min(quota_limit), ..Default::default()
            }) })
    }

    #[cfg(test)]
    pub(crate) fn with_test_quota(mut self, quota: usize) -> Self {
        self.remaining = AtomicUsize::new(quota);
        if let Some(stats) = &mut self.stats { stats.quota = quota; }
        self
    }

    pub fn check(&self) -> Result<(), String> {
        if self.signal.cancelled() || Instant::now() >= self.deadline {
            return Err(EXHAUSTED.into());
        }
        Ok(())
    }

    pub fn finish(&self) -> Result<(), String> {
        self.check()?;
        self.signal.state.compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ()).map_err(|_| EXHAUSTED.to_owned())
    }

    /// The coordinator reserves whole disjoint shards before starting any of them.
    /// A failed reservation leaves the parent available for original-order serial billing.
    pub fn reserve(&self, amount: usize) -> Option<Reservation<'_>> {
        self.remaining.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(amount)).ok()?;
        Some(Reservation { parent: self, budget: Self {
            started: self.started, seconds: self.seconds, deadline: self.deadline,
            remaining: AtomicUsize::new(amount), signal: self.signal.clone(), threads: 1, stats: None,
        } })
    }

    /// Charge the actual uncached scoring operation, including direct (non-search) trials.
    pub fn evaluation(&self) -> Result<(), String> {
        self.check()?;
        if self.remaining.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1)).is_err() {
            self.signal.cancel();
            return Err(EXHAUSTED.into());
        }
        #[cfg(test)]
        if let Some(hook) = self.signal.after_charge.get() { hook(); }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct BatchStats {
    quota: usize,
    active: AtomicUsize,
    peak: AtomicUsize,
    window: AtomicUsize,
}

impl BatchStats {
    pub fn shard(&self, window: usize) -> ActiveShard<'_> {
        self.window.fetch_max(window, Ordering::Relaxed);
        let active = self.active.fetch_add(1, Ordering::Relaxed) + 1;
        self.peak.fetch_max(active, Ordering::Relaxed);
        ActiveShard(self)
    }
}

pub(crate) struct ActiveShard<'a>(&'a BatchStats);

impl Drop for ActiveShard<'_> {
    fn drop(&mut self) { self.0.active.fetch_sub(1, Ordering::Relaxed); }
}

impl Drop for ComputeBudget {
    fn drop(&mut self) {
        if let Some(stats) = &self.stats {
            eprintln!("wf-optimize {}", serde_json::json!({
                "seconds":self.started.elapsed().as_secs_f64(), "charged":stats.quota - *self.remaining.get_mut(),
                "threads":self.threads, "active":stats.active.load(Ordering::Relaxed),
                "peakShards":stats.peak.load(Ordering::Relaxed), "peakWindow":stats.window.load(Ordering::Relaxed),
            }));
        }
    }
}

pub(crate) struct Reservation<'a> {
    parent: &'a ComputeBudget,
    pub budget: ComputeBudget,
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        self.parent.remaining.fetch_add(*self.budget.remaining.get_mut(), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn standard_build_has_ten_minutes_with_the_existing_quota() {
        for (profile, build_search, cap) in [
            ("", true, 600.0),
            ("standard", true, 600.0),
            ("standard", false, 120.0),
            ("", false, 120.0),
            ("ultra", true, 35.0),
            ("fast", true, 60.0),
            ("deep", true, 240.0),
            ("full", true, 240.0),
        ] {
            for hint in [None, Some(900.0_f64), Some(2.0)] {
                let mut fields = json!({"profile": profile});
                if let Some(hint) = hint { fields["_searchBudgetSeconds"] = json!(hint); }
                let budget = ComputeBudget::configured(
                    Instant::now(), fields.as_object().unwrap(), 1, usize::MAX,
                    Arc::default(), build_search,
                ).unwrap();
                assert_eq!(budget.seconds, hint.unwrap_or(cap).min(cap));
                if matches!(profile, "" | "standard") {
                    assert_eq!(budget.remaining.load(Ordering::Relaxed), 600_000);
                }
            }
        }
    }

    #[test]
    fn caps_shorten_and_share() {
        for (profile, seconds, quota) in [("ultra", 35., 80_000), ("fast", 60., 300_000),
            ("standard", 120., 600_000), ("deep", 240., 1_200_000)] {
            let mut fields = json!({"profile":profile});
            for hint in [None, Some(999.0_f64), Some(0.25)] {
                if let Some(hint) = hint { fields["_searchBudgetSeconds"] = json!(hint); }
                let budget = ComputeBudget::new(Instant::now(), fields.as_object().unwrap()).unwrap();
                assert_eq!(budget.seconds, hint.unwrap_or(seconds).min(seconds));
                assert_eq!(budget.remaining.load(Ordering::Relaxed), quota);
                budget.remaining.store(1, Ordering::Relaxed);
                std::thread::scope(|s| s.spawn(|| budget.evaluation()).join().unwrap()).unwrap();
                assert!(budget.check().is_ok());
                assert_eq!(budget.evaluation(), Err(EXHAUSTED.into()));
                std::thread::scope(|s| assert_eq!(s.spawn(|| budget.check()).join().unwrap(), Err(EXHAUSTED.into())));
            }
        }
        let start = Instant::now() - Duration::from_secs(130);
        assert_eq!(ComputeBudget::new(start, &Map::new()).unwrap().check(), Err(EXHAUSTED.into()));
    }
}
