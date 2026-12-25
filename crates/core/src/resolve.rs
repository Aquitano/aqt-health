//! Which source counts where several measured the same thing. For any stretch of time it is one of them.

use std::collections::{BTreeMap, HashMap};

use chrono::TimeDelta;

use crate::metrics::{Aggregate, Metric};
use crate::number::round_half_up;
use crate::time::{Timestamp, seconds_between};

/// Raise it when a rule here changes its results, and the server derives every bucket again.
pub const VERSION: i32 = 2;

/// The length of a bucket. Every time zone is offset by a multiple of it, so local hours and days are sums of
/// whole buckets.
pub const BUCKET: TimeDelta = TimeDelta::minutes(15);

/// Sources that measure at the same time never agree on the second.
const SAME_MOMENT: TimeDelta = TimeDelta::seconds(30);

/// The largest offset between two time zones that a phone can mix up.
const FARTHEST_ZONE: TimeDelta = TimeDelta::hours(14);

/// One value of a series.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub series: i32,
    /// See [`place`]. Lower wins.
    pub rank: i32,
    pub at: Timestamp,
    pub value: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Interval {
    pub series: i32,
    /// See [`place`]. Lower wins.
    pub rank: i32,
    pub start: Timestamp,
    pub end: Timestamp,
    pub value: f64,
}

/// What counts of a series in one bucket.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bucket {
    pub count: i32,
    pub sum: f64,
    pub min: f64,
    pub max: f64,
}

/// Buckets by series and start.
pub type Buckets = BTreeMap<(i32, Timestamp), Bucket>;

/// The place of a series among all of its metric: by the rank of its provider, and then by source, so that two
/// sources of one rank never both count.
pub fn place(provider_rank: i16, source_id: i16) -> i32 {
    i32::from(provider_rank) << 16 | i32::from(source_id)
}

/// How far a changed sample can reach: to samples this far away the outcome may differ.
pub fn sample_reach(metric: &Metric) -> TimeDelta {
    if metric.repeats_in_other_zones { FARTHEST_ZONE } else { SAME_MOMENT }
}

/// The start of the bucket that `at` lies in.
pub fn bucket_start(at: Timestamp) -> Timestamp {
    floor(at, BUCKET)
}

fn floor(at: Timestamp, step: TimeDelta) -> Timestamp {
    let into = at.timestamp_micros().rem_euclid(step.num_microseconds().unwrap_or(1));
    at - TimeDelta::microseconds(into)
}

/// The samples of one metric that count, from all of its series.
pub fn samples_that_count(metric: &Metric, samples: &[Sample]) -> Vec<Sample> {
    if samples.windows(2).all(|pair| pair[0].rank == pair[1].rank) {
        return samples.to_vec();
    }
    let mut best: HashMap<Timestamp, i32> = HashMap::new();
    for sample in samples {
        let rank = best.entry(floor(sample.at, SAME_MOMENT)).or_insert(sample.rank);
        *rank = sample.rank.min(*rank);
    }
    let echoes = if metric.repeats_in_other_zones { Echoes::of(samples) } else { Echoes::default() };
    samples
        .iter()
        .filter(|sample| best[&floor(sample.at, SAME_MOMENT)] == sample.rank && !echoes.repeat(sample))
        .copied()
        .collect()
}

/// Finds values that a better source has a whole number of quarter hours earlier or later.
#[derive(Default)]
struct Echoes(HashMap<(i64, i64), Vec<(Timestamp, i32)>>);

impl Echoes {
    fn of(samples: &[Sample]) -> Self {
        let mut by_value: HashMap<_, Vec<_>> = HashMap::new();
        for sample in samples {
            by_value.entry(Self::key(sample)).or_default().push((sample.at, sample.rank));
        }
        Self(by_value)
    }

    /// Equal for equal values at equal distances from a quarter hour.
    fn key(sample: &Sample) -> (i64, i64) {
        (round_half_up(sample.value * 100.0), (sample.at - bucket_start(sample.at)).num_seconds())
    }

    fn repeat(&self, sample: &Sample) -> bool {
        self.0.get(&Self::key(sample)).is_some_and(|same| {
            same.iter().any(|(at, rank)| {
                *rank < sample.rank && *at != sample.at && (*at - sample.at).abs() <= FARTHEST_ZONE
            })
        })
    }
}

/// The intervals of one metric that count. One loses to any of a better source that it overlaps, even if that
/// one loses to a third. Within a source, the value of an interval stands for its whole time, so it keeps what the
/// preferred ones inside it leave unexplained. Either way the outcome depends only on those that overlap it.
pub fn intervals_that_count(metric: &Metric, mut intervals: Vec<Interval>) -> Vec<Interval> {
    intervals.sort_by_key(|interval| (interval.start, interval.end, interval.series));
    let mut loses = vec![false; intervals.len()];
    // For each interval the preferred ones of its source that overlap it, by their start.
    let mut preferred: Vec<Vec<Interval>> = vec![Vec::new(); intervals.len()];
    let mut open: Vec<usize> = Vec::new();
    for (index, interval) in intervals.iter().enumerate() {
        open.retain(|other| intervals[*other].end > interval.start);
        for &other in &open {
            let earlier = &intervals[other];
            if earlier.rank != interval.rank {
                loses[if interval.rank < earlier.rank { other } else { index }] = true;
            } else if metric.adds_up_at_once {
                // Different things, which all count.
            } else if preference(interval) < preference(earlier) {
                preferred[other].push(*interval);
            } else {
                preferred[index].push(*earlier);
            }
        }
        open.push(index);
    }
    let mut counting = Vec::with_capacity(intervals.len());
    for ((interval, preferred), loses) in intervals.into_iter().zip(preferred).zip(loses) {
        if loses {
            continue;
        }
        if preferred.is_empty() {
            counting.push(interval);
        } else {
            unexplained(metric, &interval, &preferred, &mut counting);
        }
    }
    counting
}

/// Lower wins among intervals of one source: the shorter, then the denser and the earlier.
fn preference(interval: &Interval) -> impl PartialOrd + use<> {
    let seconds = seconds_between(interval.start, interval.end);
    (seconds, -interval.value / seconds, interval.start, interval.series)
}

/// Spreads what an interval has beyond the preferred ones over the time that none of them covers.
fn unexplained(metric: &Metric, interval: &Interval, preferred: &[Interval], counting: &mut Vec<Interval>) {
    let Interval { start, end, .. } = *interval;
    let mut cuts: Vec<Timestamp> =
        preferred.iter().flat_map(|other| [other.start.max(start), other.end.min(end)]).collect();
    cuts.extend([start, end]);
    cuts.sort_unstable();
    cuts.dedup();

    let mut upcoming = preferred.iter().peekable();
    let mut open: Vec<&Interval> = Vec::new();
    let mut free: Vec<(Timestamp, Timestamp)> = Vec::new();
    let mut left = interval.value;
    for cut in cuts.windows(2) {
        let (from, to) = (cut[0], cut[1]);
        while let Some(other) = upcoming.next_if(|other| other.start <= from) {
            open.push(other);
        }
        open.retain(|other| other.end > from);
        match open.iter().copied().reduce(|a, b| if preference(b) < preference(a) { b } else { a }) {
            Some(best) => {
                left -= best.value * seconds_between(from, to) / seconds_between(best.start, best.end);
            }
            None => free.push((from, to)),
        }
    }
    if metric.is_count() {
        left = round_half_up(left) as f64;
    }
    if left <= 0.0 {
        return;
    }
    let seconds: f64 = free.iter().map(|(from, to)| seconds_between(*from, *to)).sum();
    let (mut passed, mut given) = (0.0, 0.0);
    for (from, to) in free {
        passed += seconds_between(from, to);
        let until = left * passed / seconds;
        // Rounding the running total keeps counts whole and their sum exact.
        let until = if metric.is_count() { round_half_up(until) as f64 } else { until };
        if until > given {
            counting.push(Interval { start: from, end: to, value: until - given, ..*interval });
        }
        given = until;
    }
}

/// Sums up what counts per series and quarter hour.
pub fn bucket_samples(samples: &[Sample]) -> Buckets {
    let mut buckets = Buckets::new();
    for sample in samples {
        let value = Bucket { count: 1, sum: sample.value, min: sample.value, max: sample.value };
        buckets
            .entry((sample.series, bucket_start(sample.at)))
            .and_modify(|b| b.add(&value))
            .or_insert(value);
    }
    buckets
}

/// Spreads intervals evenly over the quarter hours they cover.
pub fn bucket_intervals(metric: &Metric, intervals: &[Interval]) -> Buckets {
    let mut buckets = Buckets::new();
    for interval in intervals {
        let seconds = seconds_between(interval.start, interval.end);
        // Rounding the running total keeps the parts of a count whole and their sum exact.
        let until = |at: Timestamp| {
            let part = interval.value * seconds_between(interval.start, at) / seconds;
            if metric.is_count() { round_half_up(part) as f64 } else { part }
        };
        let mut start = interval.start;
        while start < interval.end {
            let bucket = bucket_start(start);
            let end = interval.end.min(bucket + BUCKET);
            let value = until(end) - until(start);
            let part = Bucket { count: 1, sum: value, min: value, max: value };
            buckets.entry((interval.series, bucket)).and_modify(|b| b.add(&part)).or_insert(part);
            start = end;
        }
    }
    buckets
}

impl Bucket {
    pub fn add(&mut self, other: &Self) {
        self.count += other.count;
        self.sum += other.sum;
        self.min = self.min.min(other.min);
        self.max = self.max.max(other.max);
    }

    /// What the values amount to: their sum, or their mean.
    pub fn total(&self, aggregate: Aggregate) -> f64 {
        match aggregate {
            Aggregate::Sum => self.sum,
            Aggregate::Mean => self.sum / f64::from(self.count),
        }
    }
}

/// Whether two stretches of time are the same event: they share at least half of the shorter one.
pub fn is_same_event(a: (Timestamp, Timestamp), b: (Timestamp, Timestamp)) -> bool {
    let shared = a.1.min(b.1) - a.0.max(b.0);
    let shorter = (a.1 - a.0).min(b.1 - b.0);
    shared > TimeDelta::zero() && shared * 2 >= shorter
}

/// Groups the records of the same event, with the best one first. `span` is when a record starts and ends,
/// `rank` how good it is with lower winning, and `joins` whether a record may join a group.
pub fn group_events<T, R: Ord>(
    mut records: Vec<T>,
    span: impl Fn(&T) -> (Timestamp, Timestamp),
    rank: impl Fn(&T) -> R,
    joins: impl Fn(&[T], &T) -> bool,
) -> Vec<Vec<T>> {
    records.sort_by_key(|record| span(record).0);
    let mut events: Vec<Vec<T>> = Vec::new();
    let mut overlapping: Vec<T> = Vec::new();
    let mut end = Timestamp::MIN_UTC;
    // Only records of one uninterrupted stretch of time can be the same event, and few share one.
    let mut group = |overlapping: &mut Vec<T>| {
        let first = events.len();
        overlapping.sort_by_key(|record| (rank(record), span(record).0));
        for record in overlapping.drain(..) {
            let is_same =
                |event: &&mut Vec<T>| is_same_event(span(&event[0]), span(&record)) && joins(event, &record);
            match events[first..].iter_mut().find(is_same) {
                Some(event) => event.push(record),
                None => events.push(vec![record]),
            }
        }
    };
    for record in records {
        let (from, to) = span(&record);
        if from >= end {
            group(&mut overlapping);
        }
        end = end.max(to);
        overlapping.push(record);
    }
    group(&mut overlapping);
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::{DISTANCE, ENERGY_INTAKE, HEART_RATE, STEPS, WEIGHT};
    use crate::time::parse_instant;

    fn at(time: &str) -> Timestamp {
        parse_instant(&format!("2026-01-01T{time}Z")).expect("instant")
    }

    fn sample(rank: i32, time: &str, value: f64) -> Sample {
        Sample { series: rank, rank, at: at(time), value }
    }

    fn interval(rank: i32, start: &str, end: &str, value: f64) -> Interval {
        Interval { series: rank, rank, start: at(start), end: at(end), value }
    }

    fn sums(buckets: &Buckets) -> Vec<(i32, String, f64)> {
        buckets.iter().map(|((series, at), b)| (*series, at.format("%H:%M").to_string(), b.sum)).collect()
    }

    #[test]
    fn the_better_source_counts_within_half_a_minute_and_the_other_fills_its_gaps() {
        let samples = [sample(0, "10:00:05", 60.0), sample(1, "10:00:20", 64.0), sample(1, "10:00:35", 66.0)];
        let counting = samples_that_count(Metric::named(HEART_RATE), &samples);
        assert_eq!(counting, [samples[0], samples[2]]);
    }

    #[test]
    fn a_weight_repeated_in_another_time_zone_counts_once() {
        let samples = [
            sample(0, "07:00:00", 82.4),
            sample(1, "09:00:00", 82.401),
            sample(1, "09:07:00", 82.4),
            sample(1, "10:00:00", 81.9),
        ];
        let counting = samples_that_count(Metric::named(WEIGHT), &samples);
        assert_eq!(counting, [samples[0], samples[2], samples[3]]);
    }

    #[test]
    fn an_interval_loses_to_any_preferred_one_it_overlaps() {
        let watch = interval(0, "10:00:00", "10:10:00", 900.0);
        let phone = interval(1, "10:05:00", "10:20:00", 700.0);
        let later = interval(1, "10:20:00", "10:30:00", 300.0);
        assert_eq!(intervals_that_count(Metric::named(STEPS), vec![later, phone, watch]), [watch, later]);
    }

    /// What counts of steps from one source, as start, end and value.
    fn steps(intervals: &[(&str, &str, f64)]) -> Vec<(String, String, f64)> {
        let intervals = intervals.iter().map(|(start, end, value)| interval(0, start, end, *value)).collect();
        let time = |at: Timestamp| at.format("%H:%M").to_string();
        let mut counting: Vec<_> = intervals_that_count(Metric::named(STEPS), intervals)
            .iter()
            .map(|counts| (time(counts.start), time(counts.end), counts.value))
            .collect();
        counting.sort_by(|a, b| a.0.cmp(&b.0));
        counting
    }

    #[test]
    fn within_a_source_a_longer_interval_keeps_what_the_shorter_ones_do_not_explain() {
        let expect = |parts: &[(&str, &str, f64)]| -> Vec<(String, String, f64)> {
            parts.iter().map(|(start, end, value)| ((*start).to_owned(), (*end).to_owned(), *value)).collect()
        };
        let hour = ("10:00:00", "11:00:00", 3000.0);
        assert_eq!(
            steps(&[hour, ("10:20:00", "10:21:00", 5.0)]),
            expect(&[("10:00", "10:20", 1015.0), ("10:20", "10:21", 5.0), ("10:21", "11:00", 1980.0)])
        );
        // Minutes that already have all of the hour are not counted twice.
        assert_eq!(
            steps(&[hour, ("10:00:00", "10:10:00", 1400.0), ("10:30:00", "10:40:00", 1610.0)]),
            expect(&[("10:00", "10:10", 1400.0), ("10:30", "10:40", 1610.0)])
        );
        // Two versions of one walk give the larger count, whichever is longer.
        assert_eq!(
            steps(&[("10:00:00", "10:10:00", 900.0), ("10:00:00", "10:11:00", 1000.0)]),
            expect(&[("10:00", "10:10", 900.0), ("10:10", "10:11", 100.0)])
        );
        assert_eq!(steps(&[hour, hour]), expect(&[("10:00", "11:00", 3000.0)]));
        assert_eq!(
            steps(&[("10:00:00", "10:10:00", 400.0), ("10:05:00", "10:15:00", 500.0)]),
            expect(&[("10:00", "10:05", 150.0), ("10:05", "10:15", 500.0)])
        );
    }

    #[test]
    fn the_foods_of_a_meal_add_up_and_another_source_does_not_repeat_them() {
        let [rice, beans] = [600.0, 300.0].map(|kcal| interval(0, "12:00:00", "12:20:00", kcal));
        let copy = interval(1, "12:00:00", "12:20:00", 900.0);
        let counting = intervals_that_count(Metric::named(ENERGY_INTAKE), vec![rice, copy, beans]);
        assert_eq!(counting, [rice, beans]);
    }

    #[test]
    fn of_two_sources_with_the_same_rank_one_counts() {
        let samples = [place(1, 7), place(1, 8)].map(|rank| Sample { rank, ..sample(0, "10:00:00", 70.0) });
        assert_eq!(samples_that_count(Metric::named(HEART_RATE), &samples), [samples[0]]);
    }

    #[test]
    fn steps_stay_whole_when_an_interval_crosses_buckets() {
        let walk = [interval(0, "10:10:00", "10:31:00", 100.0)];
        let steps = bucket_intervals(Metric::named(STEPS), &walk);
        let expected =
            [("10:00", 24.0), ("10:15", 71.0), ("10:30", 5.0)].map(|(at, sum)| (0, at.to_owned(), sum));
        assert_eq!(sums(&steps), expected);
        let distance = bucket_intervals(Metric::named(DISTANCE), &walk);
        assert!((distance.values().map(|bucket| bucket.sum).sum::<f64>() - 100.0).abs() < 1e-9);
    }

    #[test]
    fn a_bucket_keeps_count_sum_and_extremes() {
        let samples = [sample(0, "10:00:00", 60.0), sample(0, "10:14:59", 80.0), sample(0, "10:15:00", 90.0)];
        let buckets = bucket_samples(&samples);
        assert_eq!(buckets[&(0, at("10:00:00"))], Bucket { count: 2, sum: 140.0, min: 60.0, max: 80.0 });
        assert_eq!(buckets.len(), 2);
    }

    #[test]
    fn events_are_the_same_when_they_share_half_of_the_shorter_one() {
        let session = (at("10:00:00"), at("11:00:00"));
        assert!(is_same_event(session, (at("10:20:00"), at("10:40:00"))));
        assert!(is_same_event(session, (at("10:30:00"), at("11:30:00"))));
        assert!(!is_same_event(session, (at("10:50:00"), at("11:50:00"))));
    }
    #[test]
    fn records_of_one_event_are_grouped_with_the_best_first() {
        let record = |rank: i16, start: &str, end: &str| (rank, at(start), at(end));
        let records = vec![
            record(1, "10:02:00", "11:05:00"),
            record(1, "18:00:00", "19:00:00"),
            record(0, "10:00:00", "11:00:00"),
            record(0, "10:30:00", "10:40:00"),
        ];
        let events = group_events(
            records,
            |(_, start, end)| (*start, *end),
            |(rank, ..)| *rank,
            |event, (rank, ..)| event.iter().all(|(known, ..)| known != rank),
        );
        let ranks: Vec<Vec<i16>> =
            events.iter().map(|event| event.iter().map(|(rank, ..)| *rank).collect()).collect();
        assert_eq!(ranks, [vec![0, 1], vec![0], vec![1]]);
    }
}
