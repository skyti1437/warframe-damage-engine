use wfcore_lib::periodic::{Schedule, MAX_SCHEDULED_PERIODIC_EVENTS as LIMIT};

#[test]
fn energy_rates_and_thresholds() {
    for rate in [0.0, f64::from_bits(1)] {
        let mut clock = Schedule::new(600.0, rate).unwrap();
        clock.energy(50.0, (), &mut 0).unwrap();
        assert_eq!(clock.pending_sources(), 0);
    }
    for rate in [-1.0, 1000.000001, f64::NAN, f64::INFINITY] {
        assert!(Schedule::<()>::new(1.0, rate).is_err());
    }
    assert!(Schedule::<()>::new(f64::INFINITY, 1.0).is_err());
    let mut clock = Schedule::new(1.0, 1000.0).unwrap();
    for threshold in [0.0, -1.0, f64::INFINITY, f64::NAN, f64::from_bits(1)] {
        assert!(clock.energy(threshold, (), &mut 0).is_err());
    }
}

#[test]
fn aggregate_limit_before_insertion_and_constant_heap() {
    let mut clock = Schedule::new((LIMIT / 2) as f64, 1000.0).unwrap();
    let mut seq = 0;
    clock.energy(1000.0, 1, &mut seq).unwrap();
    clock.actor(1.0, 1.0, 2, &mut seq).unwrap();
    assert_eq!(seq, LIMIT as u64);
    assert!(clock.actor(0.0, 0.0, 3, &mut seq).is_err());
    for _ in 0..LIMIT {
        assert!(clock.pending_sources() <= 2);
        clock.pop_before(None).unwrap();
    }
    assert_eq!(clock.pending_sources(), 0);
    let mut over = Schedule::new((LIMIT + 1) as f64, 1.0).unwrap();
    assert!(over.energy(1.0, (), &mut 0).is_err());
    assert_eq!(over.pending_sources(), 0);
}

#[test]
fn endpoint_and_same_time_order() {
    let mut clock = Schedule::new(2.0, 1.0).unwrap();
    let mut seq = 1; // Initial fire already queued.
    clock.actor(0.0, 1.0, "actor", &mut seq).unwrap();
    clock.energy(1.0, "energy", &mut seq).unwrap();
    assert_eq!(clock.pop_before(Some((0.0, 1))), None);
    let mut observed = Vec::new();
    while let Some(event) = clock.pop_before(Some((2.0, seq + 1))) { observed.push(event); }
    assert_eq!(observed, [(0.0, 2, "actor"), (1.0, 3, "actor"), (1.0, 5, "energy"),
                           (2.0, 4, "actor"), (2.0, 6, "energy")]);
}

#[test]
fn samples_share_the_limit_and_clip_the_last_time() {
    let mut clock = Schedule::new(1.1, 0.0).unwrap();
    clock.samples(0.5, (), &mut 0).unwrap();
    assert_eq!(clock.pending_sources(), 1);
    let times: Vec<_> = std::iter::from_fn(|| clock.pop_before(None).map(|e| e.0)).collect();
    assert_eq!(times, [0.5, 1.0, 1.1]);
    let mut huge = Schedule::new(f64::MAX, 1.0).unwrap();
    assert!(huge.samples(0.25, (), &mut 0).is_err());
}
