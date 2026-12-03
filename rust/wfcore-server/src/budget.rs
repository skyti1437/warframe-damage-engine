use serde_json::{Map, Value};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

pub(crate) const EXHAUSTED: &str = "compute_budget_exhausted";

/// Owned by the request. Every solver pass, including recursive solves, borrows this allowance.
pub(crate) struct ComputeBudget {
    pub started: Instant,
    pub seconds: f64,
    pub deadline: Instant,
    remaining: AtomicUsize,
    cancelled: AtomicBool,
}

impl ComputeBudget {
    pub fn new(started: Instant, fields: &Map<String, Value>) -> Result<Self, String> {
        let profile = fields.get("profile").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase();
        let (cap, quota) = match profile.as_str() {
            "ultra" => (35.0, 80_000), "fast" => (60.0, 300_000),
            "deep" | "full" => (240.0, 1_200_000), _ => (120.0, 600_000),
        };
        let seconds = match fields.get("_searchBudgetSeconds") {
            None => cap,
            Some(value) => value.as_f64().filter(|n| n.is_finite() && *n > 0.0)
                .ok_or("_searchBudgetSeconds must be a finite positive number")?.min(cap),
        };
        Ok(Self { started, seconds, deadline: started + Duration::from_secs_f64(seconds),
            remaining: AtomicUsize::new(quota), cancelled: AtomicBool::new(false) })
    }

    #[cfg(test)]
    pub(crate) fn with_test_quota(mut self, quota: usize) -> Self {
        self.remaining = AtomicUsize::new(quota);
        self
    }

    pub fn check(&self) -> Result<(), String> {
        if self.cancelled.load(Ordering::Acquire) || Instant::now() >= self.deadline {
            return Err(EXHAUSTED.into());
        }
        Ok(())
    }

    /// Charge the actual uncached scoring operation, including direct (non-search) trials.
    pub fn evaluation(&self) -> Result<(), String> {
        self.check()?;
        if self.remaining.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1)).is_err() {
            self.cancelled.store(true, Ordering::Release);
            return Err(EXHAUSTED.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
