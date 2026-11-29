use wfcore_lib::{
    replay::{self, CycleSpec, ObjectId, ReplayProvider, ReplayResult, ResolveInput, Stats, TrajectoryInput, Types, ViewContext},
    tables::{Core, Location, TargetTables},
};

struct Gun {
    damage_type: &'static str,
    duration: f64,
    co: bool,
    delay: f64,
}

impl ReplayProvider for Gun {
    fn supports_co_variants(&self) -> bool { false }

    fn sequential_gun_hits(&self) -> bool { true }

    fn resolve(&self, input: ResolveInput) -> ReplayResult<(ObjectId, Option<ObjectId>)> {
        Ok((usize::from(self.co && input.live_types.unwrap_or_default() == 1.0), None))
    }

    fn stats(&self, object: ObjectId, ctx: &mut ViewContext<'_>) -> ReplayResult<Stats> {
        let damage_types = vec![(ctx.types.id(self.damage_type), if object == 1 { 44.0 } else { 20.0 })];
        let core = Core {
            damage_types: damage_types.clone(),
            crit_multiplier: 1.0,
            noncrit_damage_multiplier: 1.0,
            falloff_multiplier: 1.0,
            faction_all: 1.0,
            faction_target: 1.0,
            faction_bracket: 1.0,
            multishot: 2.0,
            bodyshot_crit_multiplier: 1.0,
            headshot_bonus_multiplier: 1.0,
            status_chance: f64::from(self.co),
            proc_duration_multiplier: self.duration,
            proc_damage_multiplier: 1.0,
            ..Core::default()
        };
        Ok(Stats {
            obj: object,
            magazine: 10.0,
            ammo_cost: 1.0,
            reload_time: 1000.0,
            fire_rate: 10.0,
            multishot: core.multishot,
            crit_multiplier: core.crit_multiplier,
            bodyshot_crit_multiplier: core.bodyshot_crit_multiplier,
            status_chance: core.status_chance,
            proc_duration_multiplier: core.proc_duration_multiplier,
            proc_damage_multiplier: core.proc_damage_multiplier,
            primary_delay: self.delay,
            incarnon_charge_multiplier: 1.0,
            damage_types,
            core,
            ..Stats::default()
        })
    }
}

fn input(health: f64, window: f64, head: f64) -> TrajectoryInput {
    let body = Location { hit_multiplier: 1.0, hit_critical_multiplier: 1.0, head: false };
    TrajectoryInput {
        window, rate: 10.0, head, full: [0.0, 0.0, health], ehp: health,
        types: Types::new(),
        tables: TargetTables { damage: [body; 2], dot: [body; 2], ..TargetTables::default() },
        life_curve: true,
        status_rate_multiplier: 1.0,
        damage_rate_multiplier: 1.0,
        extra_scale: 1.0,
        faction_bracket: 1.0,
        puncture_cap: 5.0,
        ..TrajectoryInput::default()
    }
}

#[test]
fn zero_duration_status_is_visible_only_to_later_pellets_in_the_same_shot() {
    let types = ["DT_FIRE", "DT_SLASH", "DT_POISON", "DT_ELECTRICITY", "DT_GAS", "DT_VIRAL"];
    for damage_type in types {
        for duration in [0.0, -0.2] {
            let gun = Gun { damage_type, duration, co: true, delay: 0.0 };
            let mut request = input(1e6, 0.15, 0.0);
            request.live_types_enabled = true;
            let result = replay::trajectory(request, &gun).unwrap();
            let details = result.details.unwrap();
            let trace: Vec<_> = details.life_curve.unwrap().into_iter()
                .map(|(time, damage, _, source)| (time, damage, source)).collect();
            println!("{damage_type} duration={duration} shots={} trace={trace:?} procs={:?}",
                result.attacks, details.proc_counts);
            assert_eq!(trace, [(0.0, 20.0, 0), (0.0, 44.0, 0), (0.1, 20.0, 0), (0.1, 44.0, 0)]);
            assert_eq!(details.proc_counts, [(damage_type.to_owned(), 4.0)]);
        }
    }
}

#[test]
fn a_late_projectile_batch_charges_only_for_hits_on_its_live_target() {
    let gun = Gun { damage_type: "DT_IMPACT", duration: 1.0, co: false, delay: 0.07 };
    let cycle = CycleSpec { hits: 50.0, enter: 0.5, exit: 0.5, pool: 50.0, charge_on: 0,
        kill_charged: false, charge_before_fire: false, damage_scale: 1.0, source_mode_charge: false };
    for (health, window, aim, expected) in [(1.0, 0.06, 1.0, 0.0), (1.0, 0.08, 1.0, 1.0),
        (1e6, 0.08, 1.0, 2.0), (1.0, 0.08, 0.0, 0.0)] {
        let mut request = input(health, window, aim);
        request.cycle = Some(cycle);
        let result = replay::trajectory_sampled(request, &gun).unwrap();
        let gauge = result.samples.last().unwrap().gauge;
        assert_eq!(gauge, expected, "health={health}, window={window}, aim={aim}");
    }
}
