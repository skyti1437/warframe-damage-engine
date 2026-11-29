use wfcore_lib::{
    replay::{self, ObjectId, ReplayProvider, ReplayResult, ResolveInput, StackKey, StackValue, Stats, TrajectoryInput, ViewContext},
    tables::{Core, Location, TargetTables},
};

struct MagneticGun {
    preset: usize,
    break_damage: f64,
    natural: f64,
    electric: f64,
    status_damage: f64,
}

impl ReplayProvider for MagneticGun {
    fn initial_magnetic_stacks(&self) -> usize { self.preset }

    fn resolve(&self, input: ResolveInput) -> ReplayResult<(ObjectId, Option<ObjectId>)> {
        let index = input.stacks.iter().find_map(|(key, value)| match (key, value) {
            (StackKey::Named("__projectileSequenceIndex"), StackValue::Index(i)) => Some(*i),
            _ => None,
        }).unwrap_or(0);
        Ok((index, None))
    }

    fn stats(&self, index: ObjectId, ctx: &mut ViewContext<'_>) -> ReplayResult<Stats> {
        let damage = if index == 0 { 1.0 } else { self.break_damage };
        let impact = ctx.types.id("DT_IMPACT");
        let magnetic = ctx.types.id("DT_MAGNETIC");
        let electric = ctx.types.id("DT_ELECTRICITY");
        let natural = if index == 0 && self.natural != 0.0 { vec![(magnetic, self.natural)] } else { Vec::new() };
        let core = Core {
            damage_types: vec![(impact, damage)],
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
            proc_duration_types: vec![(magnetic, 0.5 / 6.0)],
            proc_damage_multiplier: self.status_damage,
            native_forced_procs: natural,
            dot_elemental_multipliers: vec![(electric, self.electric)],
            ..Core::default()
        };
        Ok(Stats {
            obj: index,
            magazine: 2.0,
            ammo_cost: 1.0,
            reload_time: 1000.0,
            fire_rate: 4.0,
            multishot: core.multishot,
            crit_multiplier: core.crit_multiplier,
            bodyshot_crit_multiplier: core.bodyshot_crit_multiplier,
            crit_chance: core.crit_chance,
            proc_duration_multiplier: core.proc_duration_multiplier,
            proc_damage_multiplier: core.proc_damage_multiplier,
            damage_types: core.damage_types.clone(),
            native_forced_procs: core.native_forced_procs.clone(),
            core,
            ..Stats::default()
        })
    }
}

fn trajectory_input(full: [f64; 3], window: f64, weakness: f32) -> TrajectoryInput {
    let body = Location { hit_multiplier: 1.0, hit_critical_multiplier: 1.0, head: false };
    TrajectoryInput {
        window, rate: 4.0, full, ehp: full.iter().sum(),
        status_rate_multiplier: 1.0, damage_rate_multiplier: 1.0,
        faction_bracket: 1.0, puncture_cap: 5.0, life_curve: true,
        tables: TargetTables { damage: [body; 2], dot: [body; 2], ..TargetTables::default() },
        projectile_sequence_length: 2,
        magnetic_proxy: Some((1.0, 2.0)), magnetic_weakness: Some(weakness),
        ..TrajectoryInput::default()
    }
}

#[test]
fn preset_magnetic_uses_the_desktop_pool_and_breaking_weapon_for_each_tick() {
    let cases = [
        ([0.0, 19157.0, 1e6], 0.0, 1.0, 1914.0, 957.5, 958.0),
        ([103623.0, 0.0, 1e6], 0.5, 1.0, 6908.0, 3454.5, 3455.0),
        ([103623.0, 0.0, 1e6], 0.5, f64::from(2.65_f32), 6908.0, 9154.425329446793, 9154.0),
        ([103605.15644066554, 0.0, 1e6], 0.5, 1.0, 6906.0, 3453.5, 3454.0),
        ([103605.15644066554, 0.0, 1e6], 0.5, f64::from(2.65_f32), 6906.0, 9151.775329351425, 9152.0),
    ];
    for (pools, weakness, electric, parent, raw_tick, rounded_tick) in cases {
        for preset in [0, 10] {
            let gun = MagneticGun { preset, break_damage: 2.0 * (pools[0] + pools[1]),
                natural: 0.0, electric, status_damage: 1.0 };
            let output = replay::trajectory(trajectory_input(pools, 5.75, weakness), &gun).unwrap();
            let details = output.details.unwrap();
            let trace = details.life_curve.unwrap();
            let ticks: Vec<_> = trace.iter().filter(|row| row.3 == 1).map(|row| (row.0, row.1)).collect();
            println!("pool={pools:?} preset={preset} electric={electric} break={:?}, ticks={ticks:?}", details.magnetic_breaks);
            if preset == 0 {
                assert!(details.magnetic_breaks.is_empty());
                assert!(ticks.is_empty());
                continue;
            }
            assert_eq!(details.magnetic_breaks.len(), 1);
            assert_eq!(details.magnetic_breaks[0].2, 10.0);
            assert_eq!(trace.iter().filter(|row| row.3 == 0).last().unwrap().1, parent);
            assert_eq!(details.proc_counts, [("DT_ELECTRICITY".to_owned(), 1.0)]);
            assert_eq!(ticks.len(), 6);
            for (index, (time, damage)) in ticks.into_iter().enumerate() {
                assert_eq!(time, 0.25 + index as f64);
                assert!((damage - raw_tick).abs() < 1e-6);
                assert_eq!(damage.round(), rounded_tick);
            }
        }
    }
}

#[test]
fn natural_magnetic_and_the_preset_share_the_cap_and_expire_independently() {
    let gun = MagneticGun { preset: 9, break_damage: 128.0, natural: 2.0, electric: 1.0, status_damage: 1.0 };
    let output = replay::trajectory_sampled(trajectory_input([100.0, 0.0, 10000.0], 6.25, 0.0), &gun).unwrap();
    let at = |time| output.samples.iter().find(|p| p.time == time).unwrap();
    assert_eq!(at(0.25).pools[0], 96.0);
    let layers = |time| at(time).stacks[3];
    assert_eq!(layers(0.25), 10.0);
    assert_eq!(layers(0.75), 9.0);
    assert_eq!(layers(6.25), 0.0);
    let details = output.details.unwrap();
    assert_eq!(details.magnetic_breaks[0].2, 10.0);
    assert_eq!(details.proc_counts, [("DT_MAGNETIC".to_owned(), 2.0), ("DT_ELECTRICITY".to_owned(), 1.0)]);
}

#[test]
fn a_new_target_receives_the_request_preset_at_its_own_spawn() {
    let gun = MagneticGun { preset: 3, break_damage: 200.0, natural: 1.0, electric: 1.0, status_damage: 1.0 };
    let output = replay::trajectory_sampled(trajectory_input([10.0, 0.0, 10.0], 6.5, 0.0), &gun).unwrap();
    let point = |time| output.samples.iter().find(|p| p.time == time).unwrap();
    assert_eq!(point(0.5).generation, 1);
    assert_eq!(point(0.5).stacks[3], 3.0);
    assert_eq!(point(6.0).stacks[3], 3.0);
    assert_eq!(point(6.5).stacks[3], 0.0);
}

#[test]
fn preset_break_preserves_the_parent_when_the_electric_child_is_immune() {
    let pools = [0.0, 10_000.0, 1e6];
    let gun = MagneticGun { preset: 1, break_damage: 20_000.0, natural: 0.0, electric: 1.0, status_damage: 1.5 };
    for immune in [false, true] {
        let mut input = trajectory_input(pools, 5.75, 0.0);
        input.magnetic_electric_immune = immune;
        let details = replay::trajectory(input, &gun).unwrap().details.unwrap();
        let trace = details.life_curve.unwrap();
        assert_eq!(trace.iter().filter(|row| row.3 == 0).last().unwrap().1, 150.0);
        let ticks: Vec<_> = trace.iter().filter(|row| row.3 == 1).map(|row| row.1).collect();
        assert_eq!(ticks, if immune { vec![] } else { vec![113.0; 6] });
    }
}
