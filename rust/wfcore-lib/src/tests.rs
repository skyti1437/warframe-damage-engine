use std::convert::Infallible;
use std::sync::Arc;

use crate::{heat, mods, proc, pymath, replay, spatial, sustained, tables};

#[test]
fn replay_damage_type_ids_and_custom_names_survive_cloning() {
    let builtin = [
        "DT_FIRE", "DT_FREEZE", "DT_GAS", "DT_EXPLOSION", "DT_VIRAL", "DT_CORROSIVE", "DT_MAGNETIC",
        "DT_PUNCTURE", "DT_ELECTRICITY", "DT_SLASH", "DT_CINEMATIC", "DT_VOID", "DT_RADIANT",
        "DT_IMPACT", "DT_POISON", "DT_SENTIENT", "DT_RADIATION",
        "DT_TAU_IMPACT", "DT_TAU_PUNCTURE", "DT_TAU_SLASH",
    ];
    let mut types = replay::Types::new();
    for (id, name) in builtin.into_iter().enumerate() {
        let id = id as replay::D;
        assert_eq!(types.get(name), Some(id));
        assert_eq!(types.id(name), id);
        assert_eq!(types.name(id), name);
    }
    let next = builtin.len() as replay::D;
    assert_eq!(types.id("DT_CUSTOM"), next);
    let mut snapshot = types.clone();
    assert_eq!(snapshot.id("DT_CUSTOM"), next);
    assert_eq!(snapshot.name(next), "DT_CUSTOM");
    assert_eq!(snapshot.id("DT_SNAPSHOT"), next + 1);
    assert_eq!(types.get("DT_SNAPSHOT"), None);
    assert_eq!(types.id("DT_OTHER"), next + 1);
    assert_eq!(snapshot.get("DT_OTHER"), None);
}

#[test]
fn compensated_sum_and_signed_zero() {
    assert_eq!(pymath::psum([1e16, 1.0, -1e16]).to_bits(), 1.0_f64.to_bits());
    assert_eq!(pymath::psum([-0.0]).to_bits(), 0.0_f64.to_bits());
    assert_eq!(pymath::pmin(-0.0, 0.0).to_bits(), (-0.0_f64).to_bits());
    assert_eq!(pymath::pow(f64::NAN, 0.0).to_bits(), 1.0_f64.to_bits());
    assert!(pymath::psum([f64::INFINITY, f64::NEG_INFINITY]).is_nan());
}

#[test]
fn heat_ramps_and_expires() {
    let mut chains = heat::HeatChains::new();
    chains.add(0.0, 0.0, 1.0, 12.0, 6.0, 1.0);
    assert_eq!(chains.count().to_bits(), 1.0_f64.to_bits());
    assert_eq!(chains.seed().to_bits(), 12.0_f64.to_bits());
    assert_eq!(chains.strip(0.5).to_bits(), 0.15_f64.to_bits());
    assert_eq!(chains.strip(2.0).to_bits(), 0.5_f64.to_bits());
    chains.expire(6.25);
    assert_eq!(chains.alive().to_bits(), 0.0_f64.to_bits());
    assert_eq!(chains.seed().to_bits(), 0.0_f64.to_bits());
    assert_eq!(chains.strip(9.25).to_bits(), 0.3_f64.to_bits());
}

#[test]
fn capped_pool_and_presence_expire_on_the_same_boundary() {
    let mut pool = proc::CappedPool::new(2.0);
    assert!(pool.add(1.0, 0.5, 0.5));
    assert!(pool.add(2.0, 0.0, 1.0));
    assert_eq!(pool.distribution(), &[0.0, 0.5, 0.5]);
    pool.expire(1.0);
    assert_eq!(pool.stats(), (1.0, 1.5));
    pool.expire(1.25);
    assert_eq!(pool.distribution(), &[0.0, 1.0, 0.0]);

    let mut presence = proc::StatusPresence::new();
    presence.add(1.0, 0.0);
    presence.add(2.0, 0.5);
    assert_eq!(presence.probability(1.0).to_bits(), 1.0_f64.to_bits());
    assert_eq!(presence.probability(1.25).to_bits(), 0.5_f64.to_bits());
}

fn damage_effect(index: usize, upgrade: &str, value: f64) -> mods::ClassifiedEffect {
    let row = mods::EffectInput {
        operation: "STACKING_MULTIPLY".into(),
        value,
        upgrade: upgrade.into(),
        damage_type: None,
        symbol: None,
        source: None,
        runtime_kind: None,
        runtime_damage_type: None,
        runtime_chance: None,
        runtime_threshold: None,
        runtime_multiplier: 1.0,
    };
    mods::ClassifiedEffect {
        index,
        row: Arc::new(row.into()),
        status: 0,
        message: None,
        unsupported: None,
    }
}

#[test]
fn mods_preserve_scalar_types_and_effect_indexes() {
    let impact = mods::intern("DT_IMPACT");
    let prep = mods::ModsPrep {
        base: vec![(impact, 16.0)],
        innate_multishot: 1.0,
        base_magazine: 10.0,
        crit_multiplier: mods::Num::I(2),
        fire_rate: mods::Num::I(2),
        ammo_cost: 1.0,
        co_base_fraction: 1.0,
        ..Default::default()
    };
    let input = mods::ModsInput {
        effects: vec![
            damage_effect(4, "WEAPON_DAMAGE_AMOUNT", 0.5),
            damage_effect(8, "WEAPON_DAMAGE_IF_VICTIM_PROC_ACTIVE", 0.25),
        ],
        skipped: vec!["示例".into(), "示例".into()],
        victim_status_count: 2.0,
        need_spec: true,
    };
    let result = mods::apply_mods(&prep, input, std::iter::empty::<Result<_, Infallible>>()).unwrap();
    let fields = result.fields;
    assert_eq!(fields.damage_types.0, vec![(impact, 32.0)]);
    assert!(matches!(fields.fire_rate, mods::Num::I(2)));
    assert_eq!(fields.status_condition_damage_multiplier.to_bits(), 1.5_f64.to_bits());
    assert_eq!(fields.co_bucket, vec![8]);
    assert_eq!(fields.skipped, vec!["示例"]);
    assert!(matches!(result.spec.unwrap().scale_effects.as_slice(), [mods::Scale::Installed(4)]));
}

fn impact_core() -> tables::Core {
    tables::Core {
        damage_types: vec![(tables::IMPACT, 20.0)],
        crit_multiplier: 2.0,
        noncrit_damage_multiplier: 1.0,
        falloff_multiplier: 1.0,
        faction_all: 1.0,
        faction_target: 1.0,
        faction_bracket: 1.0,
        multishot: 1.0,
        headshot_bonus_multiplier: 1.0,
        bodyshot_crit_multiplier: 1.0,
        proc_duration_multiplier: 1.0,
        proc_damage_multiplier: 1.0,
        fire_rate: 1.0,
        ..Default::default()
    }
}

#[test]
fn sustained_scales_the_first_shot_over_the_magazine() {
    let target = sustained::SustainedTarget {
        armour_base: 0.0,
        armour_strip: 0.0,
        aura_armour_reduction: 0.0,
        elemental_armour_strip: 0.0,
        overguard: 0.0,
        shield: 0.0,
        magnetic_stacks: 0,
        shielded: false,
        faction_deltas: Vec::new(),
        armour_bypass: Vec::new(),
        shield_bypass: Vec::new(),
        target_faction: String::new(),
        faction_bracket: 1.0,
        body: (1.0, 1.0, false),
        located: (1.0, 1.0, false),
        head_eligible: false,
        existing_magnetic: 0,
    };
    for total in [false, true] {
        let dps = sustained::sustained_status(&target, sustained::SustainedInput {
            types: &replay::Types::new(),
            core: &impact_core(),
            attacks_per_second: 2.0,
            status_rate_multiplier: 1.0,
            damage_rate_multiplier: 1.0,
            total,
            magazine: 2.0,
            first_shot_bonus: 0.25,
        });
        assert_eq!(dps.to_bits(), 45.0_f64.to_bits());
    }
}

#[test]
fn spatial_ties_and_disabled_reverse_edges() {
    let bvh = spatial::SpatialIndex::new(
        vec![[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [0.0, 1.0, 1.0]],
        vec![[0, 1, 2], [0, 2, 1]],
    ).unwrap();
    let origin = [0.25, 0.25, 0.0];
    let direction = [0.0, 0.0, 2.0];
    assert_eq!(bvh.raycast(origin, direction, 2.0, 1e-5), Ok(Some((1.0, 0))));
    assert_eq!(bvh.all_hits(origin, direction, 2.0, 1e-5, 2), Ok(vec![(1.0, 0), (1.0, 1)]));

    let graph = spatial::PathGraph::new(3, vec![(0, 1, 0.5, 10), (1, 2, 0.5, 11), (0, 2, 2.0, 12)]).unwrap();
    assert_eq!(graph.search(0, false, vec![]), Ok((vec![0.0, 0.5, 1.0], vec![-1, 0, 1], vec![-1, 0, 1])));
    assert_eq!(graph.search(2, true, vec![11]), Ok((vec![2.0, f64::INFINITY, 0.0], vec![2, -1, -1], vec![2, -1, -1])));
}

struct FixedWeapon;

impl replay::ReplayProvider for FixedWeapon {
    fn resolve(&self, _input: replay::ResolveInput) -> replay::ReplayResult<(replay::ObjectId, Option<replay::ObjectId>)> {
        Ok((0, None))
    }

    fn stats(&self, object: replay::ObjectId, _context: &mut replay::ViewContext<'_>)
        -> replay::ReplayResult<replay::Stats> {
        assert_eq!(object, 0);
        let core = impact_core();
        Ok(replay::Stats {
            damage_types: core.damage_types.clone(),
            core,
            magazine: 100.0,
            fire_rate: 1.0,
            ammo_cost: 1.0,
            multishot: 1.0,
            crit_multiplier: 2.0,
            bodyshot_crit_multiplier: 1.0,
            victim_low_health_multiplier: 1.0,
            ..Default::default()
        })
    }
}

fn replay_input() -> replay::TrajectoryInput {
    let location = tables::Location { hit_multiplier: 1.0, hit_critical_multiplier: 1.0, head: false };
    replay::TrajectoryInput {
        window: 2.5,
        rate: 1.0,
        status_rate_multiplier: 1.0,
        damage_rate_multiplier: 1.0,
        full: [0.0, 0.0, 200.0],
        ehp: 200.0,
        extra_scale: 1.0,
        faction_bracket: 1.0,
        puncture_cap: 5.0,
        tables: tables::TargetTables { damage: [location; 2], dot: [location; 2], ..Default::default() },
        ..Default::default()
    }
}

#[test]
fn replay_and_bake_emit_the_same_three_direct_hits() {
    let out = replay::trajectory(replay_input(), &FixedWeapon).unwrap();
    assert_eq!(out.attacks, 3);
    assert_eq!(out.kills, 0);
    assert_eq!(out.pools, [0.0, 0.0, 140.0]);
    assert_eq!(out.totals, [60.0, 0.0, 0.0, 0.0, 0.0]);

    let stream = replay::direct_bake_stream(replay::DirectBakeStreamInput { trajectory: replay_input() }, &FixedWeapon).unwrap();
    assert_eq!(stream, (vec![20.0, 20.0, 20.0], 200.0, 2.5));

    let mut input = replay_input();
    input.head = 1.0;
    assert!(matches!(
        replay::direct_bake_stream(replay::DirectBakeStreamInput { trajectory: input }, &FixedWeapon),
        Err(replay::ReplayError::Unsupported(_))
    ));
}

#[test]
fn replay_health_batch_isolates_targets_and_checks_input() {
    let rows = replay::trajectory_health_batch(replay_input(), &FixedWeapon,
        vec![([0.0, 0.0, 200.0], 200.0), ([0.0, 0.0, 400.0], 400.0)]).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].damage.to_bits(), 60.0_f64.to_bits());
    assert_eq!(rows[1].damage.to_bits(), 60.0_f64.to_bits());
    assert!(rows[0].kpm > rows[1].kpm);
    assert!(matches!(
        replay::trajectory_health_batch(replay_input(), &FixedWeapon, vec![]),
        Err(replay::ReplayError::Invalid(replay::InvalidReplay::Value(_)))
    ));
}

#[test]
fn energy_stack_precedes_coincident_sample_and_sample_precedes_next_shot() {
    let mut input = replay_input();
    input.window = 2.0;
    let reference = replay::trajectory_sampled(replay::TrajectoryInput { window: 2.0, ..replay_input() }, &FixedWeapon).unwrap();
    input.energy_rate = 50.0;
    input.sources.push(replay::SourceInput {
        energy_threshold: 50.0, per_event: 1.0, max_stacks: 3.0, ..Default::default()
    });
    let result = replay::trajectory_sampled(input, &FixedWeapon).unwrap();
    let coincident: Vec<_> = result.samples.iter().filter(|s| s.time == 1.0 || s.time == 2.0)
        .map(|s| (s.time, s.trigger_stacks.clone(), s.shots)).collect();
    assert_eq!(coincident, [(1.0, vec![1.0], 1), (2.0, vec![2.0], 2)]);
    assert_eq!(result.totals, reference.totals);
    assert_eq!(result.totals, [40.0, 0.0, 0.0, 0.0, 0.0]);
}

#[test]
fn tau_compounds_use_the_first_positive_physical_mod_after_primary_elements() {
    use crate::co::{apply_elements, Dict, Elements};

    let mut types = replay::Types::new();
    let mut id = |name| types.id(name);
    let (impact, puncture, slash) = (id("DT_IMPACT"), id("DT_PUNCTURE"), id("DT_SLASH"));
    let (heat, cold, electricity, poison) = (id("DT_FIRE"), id("DT_FREEZE"), id("DT_ELECTRICITY"), id("DT_POISON"));
    let (tau, bind, marrow, rend) = (id("DT_SENTIENT"), id("DT_TAU_IMPACT"), id("DT_TAU_PUNCTURE"), id("DT_TAU_SLASH"));
    let blast = id("DT_EXPLOSION");
    let elements = Elements {
        physical: [impact, puncture, slash], base: [heat, cold, electricity, poison],
        tau, tau_compounds: [bind, marrow, rend], electricity, radiation: id("DT_RADIATION"),
        combos: vec![(heat, cold, blast)],
    };
    let physical = Dict(vec![(impact, 40.0), (slash, 60.0)]);
    let apply = |base: &Dict, mods: &[(_, _)]| apply_elements(base, 100.0, mods, &[], &elements);
    let tau_mod = (Some(tau), 0.9);
    let impact_mod = (Some(impact), 1.8);
    let slash_mod = (Some(slash), 1.8);
    let puncture_mod = (Some(puncture), 1.8);

    let pure_tau = apply(&physical, &[tau_mod]);
    assert_eq!(pure_tau.get(tau), Some(90.0));
    assert_eq!(pure_tau.get(impact), Some(40.0));

    for mods in [
        [tau_mod, puncture_mod, impact_mod, slash_mod],
        [puncture_mod, impact_mod, slash_mod, tau_mod],
    ] {
        let damage = apply(&physical, &mods);
        assert_eq!(damage.get(bind), Some(202.0));
        assert_eq!(damage.get(slash), Some(168.0));
        assert_eq!(damage.get(tau), None);
    }
    let damage = apply(&physical, &[slash_mod, tau_mod, impact_mod, (Some(heat), 0.6), (Some(cold), 0.9)]);
    assert_eq!(damage.get(rend), Some(258.0));
    assert_eq!(damage.get(impact), Some(112.0));
    assert_eq!(damage.get(blast), Some(150.0));

    let elemental = Dict(vec![(heat, 100.0)]);
    let damage = apply(&elemental, &[impact_mod, tau_mod]);
    assert_eq!(damage.get(tau), Some(90.0));
    assert_eq!(damage.get(bind), None);
}

#[test]
fn tau_statuses_have_independent_presence_and_normal_and_vip_caps() {
    struct LiveTypes(std::cell::RefCell<Vec<f64>>);
    impl replay::ReplayProvider for LiveTypes {
        fn resolve(&self, input: replay::ResolveInput) -> replay::ReplayResult<(usize, Option<usize>)> {
            if let Some(count) = input.live_types {
                self.0.borrow_mut().push(count);
            }
            Ok((0, None))
        }

        fn stats(&self, object: usize, context: &mut replay::ViewContext<'_>) -> replay::ReplayResult<replay::Stats> {
            FixedWeapon.stats(object, context)
        }
    }

    let provider = LiveTypes(Default::default());
    for (vip, expected) in [(false, [10.0, 10.0, 8.0, 10.0]), (true, [4.0, 4.0, 4.0, 4.0])] {
        let mut input = replay_input();
        input.vip_status_caps = vip;
        input.live_types_enabled = true;
        input.forced_procs = ["DT_SENTIENT", "DT_TAU_IMPACT", "DT_TAU_PUNCTURE", "DT_TAU_SLASH"]
            .map(|name| (input.types.id(name), 12.0)).to_vec();
        input.tables.forced_procs = input.forced_procs.clone();
        let replay = replay::trajectory_sampled(input, &provider).unwrap();
        assert!(replay.samples.iter().any(|sample| sample.tau_stacks == expected));
        assert!(provider.0.borrow().contains(&4.0));
        assert_eq!(replay.details.unwrap().proc_counts.len(), 4);
    }
}

#[test]
fn tau_compound_statuses_expire_after_eight_seconds() {
    struct SlowWeapon;
    impl replay::ReplayProvider for SlowWeapon {
        fn resolve(&self, input: replay::ResolveInput) -> replay::ReplayResult<(usize, Option<usize>)> {
            FixedWeapon.resolve(input)
        }

        fn stats(&self, object: usize, context: &mut replay::ViewContext<'_>) -> replay::ReplayResult<replay::Stats> {
            let mut stats = FixedWeapon.stats(object, context)?;
            stats.fire_rate = 0.1;
            stats.core.fire_rate = 0.1;
            Ok(stats)
        }
    }

    let mut input = replay_input();
    input.window = 9.0;
    input.rate = 0.1;
    input.forced_procs = ["DT_SENTIENT", "DT_TAU_IMPACT", "DT_TAU_PUNCTURE", "DT_TAU_SLASH"]
        .map(|name| (input.types.id(name), 1.0)).to_vec();
    input.tables.forced_procs = input.forced_procs.clone();
    let result = replay::trajectory_sampled(input, &SlowWeapon).unwrap();
    assert_eq!(result.attacks, 1);
    assert!(result.samples.iter().any(|point| point.time > 7.5 && point.time < 8.0 && point.tau_stacks == [1.0; 4]));
    assert!(result.samples.iter().filter(|point| point.time > 8.0).all(|point| point.tau_stacks == [0.0; 4]));
}
