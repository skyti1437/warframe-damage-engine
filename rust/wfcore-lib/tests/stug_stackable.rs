use std::rc::Rc;
use wfcore_lib::stackable::{self, Action, EventKind, Parts, Profile, Projectiles, State};

fn profile(max_stack: f64, child: bool) -> Rc<Profile> {
    Rc::new(Profile {
        kind: stackable::STUG, embed_seconds: 1.5, max_life: 8.0, embed_interval: 1.0,
        max_stack, merge_low: 0.0, merge_high: 0.0, merge_native: 0.0, attach_at_stack: 0.0,
        singularity_interval: 0.0, reset_life: true, stacked_life: 1.5, initial_stack: 1.0,
        child, child_max: 5.0, child_min: 2.0, child_bounces: 2.0, child_life: 4.0,
        child_death_multiplier: 2.5, child_active_limit: 70.0,
    })
}

struct Clock {
    clock: Projectiles,
    pending: Vec<Action>,
    hits: Vec<(f64, usize, f64, f64)>,
}

impl Clock {
    fn new(state: State) -> Self {
        let mut clock = Projectiles::new(state);
        clock.events = Some(Vec::new());
        Self { clock, pending: Vec::new(), hits: Vec::new() }
    }

    fn add_actions(&mut self, time: f64, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Hit { part, scale, weight } => self.hits.push((time, part, scale, weight)),
                _ => self.pending.push(action),
            }
        }
    }

    fn deploy(&mut self, time: f64, profile: &Rc<Profile>, layers: f64) {
        let parts = Parts { embed: Some(1), explosion: Some(2), child: Some(3), ..Parts::default() };
        let mut actions = Vec::new();
        self.clock.deploy(&mut actions, time, profile, parts, layers, 0);
        self.add_actions(time, actions);
    }

    fn advance(&mut self, until: f64) {
        let time = |action: &Action| match action {
            Action::Life { time, .. } | Action::Child { time, .. } => *time,
            Action::Hit { .. } => unreachable!("命中应已当场结算"),
        };
        while let Some((index, when)) = self.pending.iter().enumerate().map(|(i, a)| (i, time(a)))
            .filter(|&(_, t)| t <= until).min_by(|a, b| a.1.total_cmp(&b.1)) {
            let mut actions = Vec::new();
            match self.pending.remove(index) {
                Action::Life { group, token, action, .. } => self.clock.life(&mut actions, when, group, token, action),
                Action::Child { group, multiplier, hits, .. } => self.clock.child(&mut actions, when, group, multiplier, hits),
                Action::Hit { .. } => unreachable!("命中应已当场结算"),
            }
            self.add_actions(when, actions);
        }
    }

    fn explosions(&self) -> Vec<(f64, f64, &'static str)> {
        self.clock.events.as_ref().unwrap().iter().filter_map(|event| match event.kind {
            EventKind::Explosion { trigger } => Some((event.time, event.stacks, trigger)),
            _ => None,
        }).collect()
    }
}

#[test]
fn born_full_uses_the_original_timer_when_another_blob_hits_the_cap() {
    for cap in [5.0, 10.0] {
        let profile = profile(cap, cap == 5.0);
        let mut clock = Clock::new(State::default());
        clock.deploy(0.0, &profile, cap);
        clock.advance(0.25);
        clock.deploy(0.25, &profile, cap);
        clock.advance(1.49);
        assert_eq!(clock.clock.explosions, 0);
        clock.advance(2.0);
        assert_eq!(clock.explosions(), [(1.5, cap, "timer")]);
        assert_eq!(clock.hits, [(0.0, 1, cap, 1.0), (1.0, 1, cap, 1.0), (1.5, 2, cap, 1.0)]);
        assert_eq!(clock.clock.merged, 0.0);
    }
}

#[test]
fn four_plus_one_explodes_at_the_merge_and_cancels_both_fuse_events() {
    let profile = profile(5.0, true);
    let mut clock = Clock::new(State::default());
    clock.deploy(0.0, &profile, 4.0);
    clock.advance(0.25);
    clock.deploy(0.25, &profile, 1.0);
    clock.advance(2.0);
    assert_eq!(clock.explosions(), [(0.25, 5.0, "merge")]);
    assert_eq!(clock.hits, [(0.0, 1, 4.0, 1.0), (0.25, 2, 5.0, 1.0)]);
    assert_eq!(clock.clock.child_projectiles, 5);
}

#[test]
fn child_hits_use_the_child_part_when_the_collision_is_specified() {
    let profile = profile(5.0, true);
    let mut clock = Clock::new(State { child_hits: 5.0, bounce_hits: 2.0, bounce_delay: 0.25, ..State::default() });
    clock.deploy(0.0, &profile, 5.0);
    clock.advance(6.0);
    assert_eq!(clock.explosions(), [(1.5, 5.0, "timer")]);
    assert_eq!(clock.clock.child_projectiles, 5);
    assert_eq!(&clock.hits[3..], [(1.75, 3, 1.0, 5.0), (2.0, 3, 1.0, 5.0), (5.5, 3, 2.5, 5.0)]);
}

#[test]
fn single_shot_overflow_is_reported_without_a_second_group() {
    for (cap, layers, remainder) in [(5.0, 5.0, 0.0), (5.0, 5.4, 0.4), (5.0, 6.0, 1.0),
                                     (10.0, 10.0, 0.0), (10.0, 12.0, 2.0)] {
        let mut clock = Clock::new(State::default());
        clock.deploy(0.0, &profile(cap, cap == 5.0), layers);
        clock.advance(2.0);
        assert_eq!(clock.explosions(), [(1.5, cap, "timer")]);
        assert_eq!(clock.clock.deployed, layers);
        assert!((clock.clock.unmodeled_remainder - remainder).abs() < 1e-9);
        assert_eq!(clock.hits, [(0.0, 1, cap, 1.0), (1.0, 1, cap, 1.0), (1.5, 2, cap, 1.0)]);
        assert_eq!(clock.clock.child_projectiles, if cap == 5.0 { 5 } else { 0 });
    }
}

#[test]
fn three_plus_three_only_adds_two_to_the_existing_group() {
    let mut clock = Clock::new(State::default());
    let profile = profile(5.0, true);
    clock.deploy(0.0, &profile, 3.0);
    clock.advance(0.25);
    clock.deploy(0.25, &profile, 3.0);
    clock.advance(2.0);
    assert_eq!(clock.explosions(), [(0.25, 5.0, "merge")]);
    assert_eq!(clock.clock.merged, 2.0);
    assert_eq!(clock.clock.unmodeled_remainder, 0.0);
    assert_eq!(clock.hits, [(0.0, 1, 3.0, 1.0), (0.25, 2, 5.0, 1.0)]);
}
