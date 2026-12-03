//! Finite, source-ordered actor and energy clocks shared by both replay kernels.
use std::cmp::Ordering;
use std::collections::BinaryHeap;

pub const MAX_ENERGY_SPEND_PER_SECOND: f64 = 1000.0;
pub const MAX_SCHEDULED_PERIODIC_EVENTS: usize = 16_384;

pub fn energy_rate(rate: f64) -> Result<f64, &'static str> {
    if (0.0..=MAX_ENERGY_SPEND_PER_SECOND).contains(&rate) { Ok(rate) }
    else { Err("energySpendPerSecond must be finite and between 0 and 1000") }
}

#[derive(Clone)]
struct Clock<T> {
    first: f64,
    interval: f64,
    ordinal: usize,
    end: usize,
    seq: u64,
    kind: T,
    last_time: f64,
}

impl<T> Clock<T> {
    fn time(&self) -> f64 { (self.first + self.ordinal as f64 * self.interval).min(self.last_time) }
}
impl<T> PartialEq for Clock<T> {
    fn eq(&self, other: &Self) -> bool { self.cmp(other) == Ordering::Equal }
}
impl<T> Eq for Clock<T> {}
impl<T> PartialOrd for Clock<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> { Some(self.cmp(other)) }
}
impl<T> Ord for Clock<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        other.time().total_cmp(&self.time()).then_with(|| other.seq.cmp(&self.seq))
    }
}

#[derive(Clone)]
pub struct Schedule<T> {
    window: f64,
    rate: f64,
    total: usize,
    clocks: BinaryHeap<Clock<T>>,
}

impl<T: Clone> Schedule<T> {
    pub fn new(window: f64, rate: f64) -> Result<Self, &'static str> {
        if !window.is_finite() || window < 0.0 { return Err("invalid replay window"); }
        Ok(Self { window, rate: energy_rate(rate)?, total: 0, clocks: BinaryHeap::new() })
    }

    fn reserve(&mut self, first: f64, interval: f64, ordinal: usize, count: f64, kind: T, seq: &mut u64, last_time: f64)
        -> Result<(), &'static str> {
        if !(0.0..=(MAX_SCHEDULED_PERIODIC_EVENTS - self.total) as f64).contains(&count) {
            return Err("scheduled periodic event limit exceeded");
        }
        let count = count as usize;
        if count > 0 {
            let last = seq.checked_add(count as u64).ok_or("event sequence overflow")?;
            let final_ordinal = ordinal + count - 1;
            if !(first + final_ordinal as f64 * interval).min(last_time).is_finite() {
                return Err("non-finite periodic event time");
            }
            self.clocks.push(Clock { first, interval, ordinal, end: ordinal + count, seq: *seq + 1, kind, last_time });
            self.total += count;
            *seq = last;
        }
        Ok(())
    }

    pub fn actor(&mut self, first: f64, interval: f64, kind: T, seq: &mut u64) -> Result<(), &'static str> {
        if !first.is_finite() || first < 0.0 || !interval.is_finite() || interval < 0.0 {
            return Err("invalid actor clock");
        }
        if first > self.window { return Ok(()); }
        let count = if interval == 0.0 { 1.0 } else { ((self.window - first) / interval).floor() + 1.0 };
        self.reserve(first, interval, 0, count, kind, seq, f64::INFINITY)
    }

    pub fn energy(&mut self, threshold: f64, kind: T, seq: &mut u64) -> Result<(), &'static str> {
        if !threshold.is_finite() || threshold <= 0.0 { return Err("invalid energy threshold"); }
        if self.rate == 0.0 { return Ok(()); }
        let interval = threshold / self.rate;
        if interval > self.window { return Ok(()); } // Includes overflow for negligible positive rates.
        if !interval.is_finite() || interval <= 0.0 { return Err("invalid energy interval"); }
        self.reserve(0.0, interval, 1, (self.window / interval).floor(), kind, seq, f64::INFINITY)
    }

    /// The final sample is taken exactly at the end of a fractional window.
    pub fn samples(&mut self, interval: f64, kind: T, seq: &mut u64) -> Result<(), &'static str> {
        if !interval.is_finite() || interval <= 0.0 { return Err("invalid sampling interval"); }
        self.reserve(0.0, interval, 1, (self.window / interval).ceil(), kind, seq, self.window)
    }

    pub fn pending_sources(&self) -> usize { self.clocks.len() }

    /// Merge with the ordinary event heap using its original time and sequence ordering.
    pub fn pop_before(&mut self, ordinary: Option<(f64, u64)>) -> Option<(f64, u64, T)> {
        let clock = self.clocks.peek()?;
        if ordinary.is_some_and(|(time, seq)| time.total_cmp(&clock.time()).then(seq.cmp(&clock.seq)) != Ordering::Greater) {
            return None;
        }
        let mut clock = self.clocks.pop().unwrap();
        let event = (clock.time(), clock.seq, clock.kind.clone());
        clock.ordinal += 1;
        if clock.ordinal < clock.end {
            clock.seq += 1;
            self.clocks.push(clock);
        }
        Some(event)
    }
}
