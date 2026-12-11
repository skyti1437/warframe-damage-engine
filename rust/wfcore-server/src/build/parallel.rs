//! Only the coordinator enumerates jobs, owns search caches and commits results.
use super::evaluate::{Evaluator, EventScores, Metric, ReplayOptions, CACHE_LIMIT};
use super::{weapon::Weapon, Request, SimResult, Value};
use crate::budget::{ComputeBudget, Reservation};
use std::cell::Cell;
use std::sync::OnceLock;
use std::thread;
use wfcore_lib::mods;

fn intern_record(value: &Value) {
    match value {
        Value::Object(fields) => {
            if let Some(name) = value["damageType"].as_str().filter(|name| !name.is_empty()) { mods::intern(name); }
            if let Some(types) = value["types"].as_object() {
                for (name, amount) in types {
                    if amount.is_number() { mods::intern(name); }
                }
            }
            fields.values().for_each(intern_record);
        }
        Value::Array(items) => items.iter().for_each(intern_record),
        _ => (),
    }
}

pub(super) fn prepare(eval: &Evaluator<'_>) -> SimResult<()> {
    // Include damage types from conditional replay components and set shells, which
    // may be materialized only after a particular card or branch is visited.
    static PREPARED: OnceLock<()> = OnceLock::new();
    PREPARED.get_or_init(|| {
        for name in ["DT_FIRE", "DT_FREEZE", "DT_ELECTRICITY", "DT_POISON", "DT_IMPACT",
            "DT_PUNCTURE", "DT_SLASH", "DT_EXPLOSION", "DT_RADIATION", "DT_GAS", "DT_MAGNETIC",
            "DT_VIRAL", "DT_CORROSIVE", "DT_ANY", "DT_CINEMATIC", "DT_FINISHER", "DT_HEALTH_DRAIN",
            "DT_PHYSICAL", "DT_SHIELD_DRAIN", "DT_SENTIENT", "DT_VOID", "DT_RADIANT",
            "DT_TAU_IMPACT", "DT_TAU_PUNCTURE", "DT_TAU_SLASH"] {
            mods::intern(name);
        }
    });
    intern_record(eval.req.weapon);
    for dataset in eval.data.mechanics.values() {
        eval.req.budget.check()?;
        if let Some(tables) = dataset.as_object() {
            for table in tables.values() {
                if let Some(record) = table.get(eval.weapon.path) { intern_record(record); }
            }
        }
    }
    for equipped in &eval.arcanes.cards { intern_record(equipped.record); }
    for card in eval.cards.iter().chain(eval.fixed_exilus) {
        eval.req.budget.check()?;
        intern_record(card.raw);
        if let Some(&shell) = eval.shells.get(&card.set) { intern_record(&eval.data.mods[shell]); }
        for effect in &card.effects { effect.prepare_row(); }
    }
    for effect in eval.riven.into_iter().flat_map(|r| &r.effects)
        .chain(&eval.evolution.effects).chain(&eval.evolution.form_effects)
        .chain(eval.evolution.sources.iter().flat_map(|s| &s.effects))
        .chain(&eval.arcane_panel.effects).chain(eval.external) {
        effect.prepare_row();
    }
    Ok(())
}

// An ordered layout has the same set of elemental bits in every permutation.
// Its signature is determined by the first pair, at most C(4,2) possibilities.
pub(super) const MAX_LAYOUTS: usize = 6;
const WINDOW: usize = 64;

impl Evaluator<'_> {
    pub fn score_bound(&self, metric: Metric<'_>) -> usize {
        if matches!(metric, Metric::Panel(_) | Metric::Proxy) { return 1; }
        let windows: usize = self.replay_options.nodes.iter().map(|node| 1 + usize::from(node.spread > 0.0)).sum();
        // Initial replay plus at most four projectile starts for every weakpoint stratum.
        windows.max(1) * (1 + 4 * self.replay_options.branches)
    }

    /// Jobs must have independent inputs. If an event cache is installed their
    /// ordered layout keys must also be disjoint. Workers see one immutable cache
    /// snapshot and return their additions to the coordinator at the barrier.
    pub fn batch<I: Sync, O: Send>(&self, jobs: &[I], cost_bound: usize,
        operation: impl Fn(&Evaluator<'_>, &I) -> SimResult<O> + Sync) -> SimResult<Vec<O>> {
        let mut output = Vec::with_capacity(jobs.len());
        for window in jobs.chunks(WINDOW) {
            self.req.budget.check()?;
            // Event heaps and sampled timelines are private to each shard.
            // Limit simultaneous heavy replays independently of cheap panel work.
            let ceiling = if cost_bound > MAX_LAYOUTS { 4 } else { self.req.budget.threads };
            let threads = self.req.budget.threads.min(ceiling).min(window.len());
            let cache_len = self.event_scores.map_or(0, |scores| scores.0.borrow().len());
            let near_cache_limit = cache_len < CACHE_LIMIT && cache_len + MAX_LAYOUTS * window.len() > CACHE_LIMIT;
            let small = cost_bound <= MAX_LAYOUTS && window.len() < 8;
            let shard_len = window.len().div_ceil(threads);
            let leases: Option<Vec<_>> = if threads > 1 && !small && !near_cache_limit && !self.replay_options.serial_trial {
                window.chunks(shard_len).map(|shard| self.req.budget.reserve(shard.len() * cost_bound)).collect()
            } else { None };
            let Some(leases) = leases else {
                // If the full reservation fails, bill through the first failing
                // operation in serial order, including its logical evaluation.
                let _active = self.req.budget.stats.as_ref().map(|s| s.shard(1));
                for job in window {
                    self.req.budget.check()?;
                    output.push(operation(self, job)?);
                }
                continue;
            };
            let snapshot = self.event_scores.map(|scores| scores.0.borrow());
            let prior = snapshot.as_deref();
            let Evaluator { data, req, stance, schedule, target, replay_defenses, proxy_defenses,
                infinite_conditions, cards, riven, fixed_exilus, arcanes, arcane_panel, evolution,
                external, capacity_limit, shells, .. } = *self;
            let ReplayOptions { scale, nodes, branches, evaluations, .. } = self.replay_options;
            let counted = evaluations.is_some();
            let modes = &self.weapon.cache;
            let stats = req.budget.stats.as_ref();
            let run = |budget: &ComputeBudget, shard: &[I]| {
                let _active = stats.map(|s| s.shard(window.len()));
                let req = Request { budget, ..req.clone() };
                let weapon = Weapon::with_cache(data, &req, modes.clone());
                let work = Cell::new(0);
                let scores = EventScores::default();
                let local = Evaluator { data, req: &req, weapon: &weapon, stance, schedule, target,
                    replay_defenses, proxy_defenses, infinite_conditions, cards, riven, fixed_exilus,
                    arcanes, arcane_panel, evolution, external, capacity_limit, shells,
                    replay_options: ReplayOptions { scale, nodes, branches, evaluations: counted.then_some(&work),
                        prior_scores: prior, serial_trial: true, memo: None }, event_scores: prior.map(|_| &scores) };
                let result: SimResult<Vec<_>> = shard.iter().map(|job| {
                    budget.check()?;
                    operation(&local, job)
                }).collect();
                (result, work.get(), scores.0.into_inner())
            };
            let shards = run_shards(window, shard_len, &leases, run)?;
            drop(snapshot);
            for (result, count, additions) in shards {
                if let Some(total) = evaluations { total.set(total.get() + count); }
                output.extend(result?);
                if let Some(scores) = self.event_scores { scores.0.borrow_mut().extend(additions); }
            }
            self.req.budget.check()?;
        }
        Ok(output)
    }
}

fn run_shards<I: Sync, O: Send>(window: &[I], width: usize, leases: &[Reservation<'_>],
    run: impl Fn(&ComputeBudget, &[I]) -> O + Sync) -> SimResult<Vec<O>> {
    thread::scope(|scope| {
        let mut chunks = window.chunks(width).zip(leases);
        let (first, lease) = chunks.next().unwrap();
        let mut handles = Vec::new();
        let run = &run;
        for (shard, lease) in chunks {
            lease.budget.check()?;
            let handle = thread::Builder::new().name("wf-optimize".into())
                .spawn_scoped(scope, move || run(&lease.budget, shard));
            handles.push((handle, shard, lease));
        }
        let mut results = vec![run(&lease.budget, first)];
        for (handle, shard, lease) in handles {
            let result = match handle {
                Ok(handle) => handle.join().expect("optimizer worker panicked"),
                // Thread creation can fail under process or memory limits.
                Err(_) => run(&lease.budget, shard),
            };
            results.push(result);
        }
        Ok(results)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget::{RequestSignal, EXHAUSTED};
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::{Duration, Instant};

    #[test]
    fn commit_reversed_shards_and_refund_unused_charges() {
        let budget = ComputeBudget::new(Instant::now(), &Default::default()).unwrap().with_test_quota(4);
        let leases = [budget.reserve(2).unwrap(), budget.reserve(2).unwrap()];
        assert!(budget.reserve(1).is_none());
        let (done, wait) = mpsc::channel();
        let wait = Mutex::new(wait);
        let completed = Mutex::new(Vec::new());
        let rows = run_shards(&[0, 1], 1, &leases, |local, jobs| {
            local.evaluation().unwrap();
            if jobs[0] == 0 { wait.lock().unwrap().recv_timeout(Duration::from_secs(5)).unwrap(); }
            completed.lock().unwrap().push(jobs[0]);
            if jobs[0] == 1 { done.send(()).unwrap(); }
            jobs[0]
        }).unwrap();
        assert_eq!(completed.into_inner().unwrap(), [1, 0]);
        assert_eq!(rows, [0, 1]);
        drop(leases);
        budget.evaluation().unwrap();
        budget.evaluation().unwrap();
        assert_eq!(budget.evaluation(), Err(EXHAUSTED.into()));
    }

    #[test]
    fn cancel_before_dispatch_and_before_publication() {
        let signal = Arc::<RequestSignal>::default();
        let budget = ComputeBudget::configured(Instant::now(), &Default::default(), 2, 2, signal.clone(), false).unwrap();
        let leases = [budget.reserve(1).unwrap(), budget.reserve(1).unwrap()];
        assert!(signal.cancel());
        assert_eq!(run_shards(&[0, 1], 1, &leases, |_, _| -> usize { panic!("dispatched after cancellation") }),
            Err(EXHAUSTED.into()));
        drop(leases);
        assert_eq!(budget.finish(), Err(EXHAUSTED.into()));
        let signal = Arc::<RequestSignal>::default();
        let budget = ComputeBudget::configured(Instant::now(), &Default::default(), 1, 1, signal.clone(), false).unwrap();
        budget.evaluation().unwrap();
        budget.finish().unwrap();
        assert!(!signal.cancel());
    }
}
