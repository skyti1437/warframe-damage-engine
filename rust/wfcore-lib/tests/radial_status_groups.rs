use wfcore_lib::{
    replay::{self, ObjectId, ReplayProvider, ReplayResult, ResolveInput,
             Stats, TrajectoryInput, ViewContext},
    tables::{Core, Location, TargetTables},
};

fn attack(object: ObjectId, context: &mut ViewContext<'_>, damage: f64, dtype: &str,
          magazine: f64, rate: f64, forced: bool) -> Stats {
    let element = context.types.id(dtype);
    let forced = if forced { vec![(element, 1.0)] } else { Vec::new() };
    let core = Core {
        damage_types: vec![(element, damage)],
        multishot: 1.0,
        crit_multiplier: 1.0,
        bodyshot_crit_multiplier: 1.0,
        headshot_bonus_multiplier: 1.0,
        noncrit_damage_multiplier: 1.0,
        faction_all: 1.0,
        faction_target: 1.0,
        faction_bracket: 1.0,
        falloff_multiplier: 1.0,
        proc_duration_multiplier: 1.0,
        proc_damage_multiplier: 1.0,
        native_forced_procs: forced.clone(),
        ..Core::default()
    };
    Stats {
        obj: object,
        magazine,
        fire_rate: rate,
        ammo_cost: 1.0,
        charge_pool_cost: 1.0,
        victim_low_health_multiplier: 1.0,

        reload_time: 20.0,
        multishot: 1.0,
        crit_multiplier: 1.0,
        bodyshot_crit_multiplier: 1.0,
        proc_duration_multiplier: 1.0,
        proc_damage_multiplier: 1.0,
        damage_types: core.damage_types.clone(),
        native_forced_procs: forced,
        core,
        ..Stats::default()
    }
}

fn input(hp: f64) -> TrajectoryInput {
    let body = Location { hit_multiplier: 1.0, hit_critical_multiplier: 1.0, head: false };
    TrajectoryInput {
        window: 6.0,
        rate: 2.0,
        full: [0.0, 0.0, hp],
        ehp: hp,
        status_rate_multiplier: 1.0,
        damage_rate_multiplier: 1.0,
        faction_bracket: 1.0,
        puncture_cap: 5.0,
        life_curve: true,
        tables: TargetTables { damage: [body; 2], dot: [body; 2], ..TargetTables::default() },
        ..TrajectoryInput::default()
    }
}

use std::rc::Rc;

use wfcore_lib::proc::{PileKernel, PileOutcome, ProcPile};

fn stack(seed: f64, landing: f64, weak: bool) -> Rc<PileKernel> {
    Rc::new(PileKernel::new(&[PileOutcome {
        probability: 1.0,
        count: 1,
        seed,
        accumulator: 0.5,
        landing,
        weak,
    }]))
}

#[test]
fn radial_groups_choose_the_latest_live_landing_after_expiry() {
    for cap in [None, Some(10)] {
        let mut same = ProcPile::new(cap);
        let mut split = ProcPile::new(cap);
        for (pile, body_group) in [(&mut same, 0), (&mut split, 1)] {
            pile.add_group(0.0, 12.0, stack(432.0, 1.8, true), Some(0), Some(3), 0);
            pile.add_group(0.0, 3.0, stack(2500.0, 1.0, false), Some(1), Some(4), body_group);
        }

        for t in 0..=3 {
            let (same_tick, _) = same.grouped_tick(f64::from(t), same.token);
            let (split_ticks, _) = split.grouped_tick(f64::from(t), split.token);
            assert_eq!(same_tick.len(), 1);
            if t < 3 {
                assert_eq!(same_tick[0].damage, 2932.5);
                assert_eq!(same_tick[0].weak_damage, 0.0);
                assert_eq!(split_ticks.len(), 2);
                assert_eq!(split_ticks[0].damage, 778.5);
                assert_eq!(split_ticks[1].damage, 2500.5);
                assert_eq!(split_ticks[1].source, Some(4));
            } else {
                assert_eq!(same_tick[0].damage, 778.5);
                assert_eq!(same_tick[0].weak_damage, 778.5);
                assert_eq!(same_tick[0].source, Some(3));
                assert_eq!(split_ticks.len(), 1);
            }
        }
    }
}

#[test]
fn gas_stack_cap_is_shared_across_fire_modes() {
    let mut gas = ProcPile::new(Some(10));
    for (group, count) in [(0, 5), (1, 6)] {
        for _ in 0..count {
            gas.add_group(0.0, 6.0, stack(10.0, 1.0, false), None, None, group);
        }
    }
    let (ticks, _) = gas.grouped_tick(0.0, gas.token);
    assert_eq!([ticks[0].count, ticks[1].count], [4.0, 6.0]);
    assert_eq!([ticks[0].damage, ticks[1].damage], [40.5, 60.5]);
}

#[test]
fn gas_evicted_at_the_cap_does_not_return_when_a_newer_group_expires() {
    let mut gas = ProcPile::new(Some(10));
    for (group, count, duration) in [(0, 8, 6.0), (1, 4, 1.0)] {
        for _ in 0..count {
            gas.add_group(0.0, duration, stack(10.0, 1.0, false), None, None, group);
        }
    }
    let (ticks, _) = gas.grouped_tick(0.0, gas.token);
    assert_eq!([ticks[0].count, ticks[1].count], [6.0, 4.0]);
    let (after, _) = gas.grouped_tick(1.0, gas.token);
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].count, 6.0);
}

struct Radial(&'static str);

impl ReplayProvider for Radial {
    fn resolve(&self, _: ResolveInput) -> ReplayResult<(ObjectId, Option<ObjectId>)> {
        Ok((0, None))
    }
    fn stats(&self, object: ObjectId, context: &mut ViewContext<'_>) -> ReplayResult<Stats> {
        Ok(attack(object, context, 400.0, self.0, 2.0, 2.0, true))
    }
    fn native_radial_groups(&self) -> bool { true }
}

#[test]
fn gas_outlives_its_host_and_hits_a_replacement_without_applying_status() {
    for (element, want_ticks, want_kills) in [("DT_ELECTRICITY", 1, 1), ("DT_GAS", 6, 2)] {
        let run = replay::trajectory_sampled(input(900.0), &Radial(element)).unwrap();
        let details = run.details.unwrap();
        let ticks: Vec<_> = run.samples.iter().filter(|sample| sample.dot_dps > 0.0).collect();
        assert_eq!(details.first_kill, Some(0.5));
        assert_eq!(run.attacks, 2);
        assert_eq!(run.kills, want_kills, "{element}");
        assert_eq!(ticks.len(), want_ticks, "{element}");
        assert_eq!(details.proc_counts, [(element.to_owned(), 1.0)]);
        for (index, tick) in ticks.iter().enumerate() {
            assert_eq!(tick.time, index as f64 + 0.25);
        }
    }
}
