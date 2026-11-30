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
