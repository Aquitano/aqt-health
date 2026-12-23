//! Derives a day's canonical steps from the raw samples of every source.
//!
//! Sources overlap: a watch and a phone both count the same walk. For any stretch of time only the
//! preferred source counts, and its steps are spread over 15-minute buckets.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{NaiveDate, TimeDelta};

use crate::number::round_half_up;
use crate::time::{Timestamp, seconds_between, utc_day};

/// Stored with every derived row. Raise it when the derivation changes its results.
pub const ALGORITHM_VERSION: i32 = 1;

const BUCKET: TimeDelta = TimeDelta::minutes(15);

#[derive(Debug, Clone, PartialEq)]
pub struct StepSample {
    pub id: i32,
    pub source_instance_id: i32,
    pub start_at: Timestamp,
    pub end_at: Timestamp,
    pub steps: i32,
    /// Position in Google's order of content changes. Later changes win where samples overlap.
    pub allocation_priority: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StepSource {
    /// Lower wins against other sources.
    pub rank: i32,
    /// Google corrects accepted intervals in place, so its own samples can overlap each other.
    pub overlaps_itself: bool,
}

/// The UTC days a sample touches. Only a stored record without an end has none; it counts for its start.
pub fn affected_dates(start_at: Timestamp, end_at: Option<Timestamp>) -> impl Iterator<Item = NaiveDate> {
    let last = end_at.map_or(start_at, |end_at| end_at - TimeDelta::nanoseconds(1)).date_naive();
    start_at.date_naive().iter_days().take_while(move |date| *date <= last)
}

/// The canonical steps of one UTC day.
#[derive(Debug, Default, PartialEq)]
pub struct DaySteps {
    pub samples: Vec<StepSample>,
    pub contributions: Vec<BucketContribution>,
}

/// The steps one sample adds to one bucket.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BucketContribution {
    pub sample_id: i32,
    pub source_instance_id: i32,
    pub start_at: Timestamp,
    pub end_at: Timestamp,
    pub steps: i64,
}

/// `samples` are all samples that touch `date`, including those that cross midnight.
pub fn derive_day(date: NaiveDate, samples: Vec<StepSample>, sources: &HashMap<i32, StepSource>) -> DaySteps {
    let (day_start, day_end) = utc_day(date);
    let canonical = select_canonical(samples, sources);

    let mut contributions: BTreeMap<(Timestamp, i32), BucketContribution> = BTreeMap::new();
    let mut counted = BTreeSet::new();
    for span in allocate_spans(&canonical, sources) {
        let (start_at, end_at) = (span.start_at.max(day_start), span.end_at.min(day_end));
        if start_at >= end_at {
            continue;
        }
        counted.insert(span.sample.id);
        for part in bucket_contributions(day_start, start_at, end_at, span.sample) {
            contributions
                .entry((part.start_at, part.sample_id))
                .and_modify(|total| total.steps += part.steps)
                .or_insert(part);
        }
    }
    DaySteps {
        samples: canonical.into_iter().filter(|sample| counted.contains(&sample.id)).collect(),
        contributions: contributions.into_values().collect(),
    }
}

/// Keeps a sample only when it is preferred over every selected sample of another source it overlaps.
fn select_canonical(mut samples: Vec<StepSample>, sources: &HashMap<i32, StepSource>) -> Vec<StepSample> {
    samples.sort_by_key(|sample| (sample.start_at, sample.end_at, sample.id));
    let preferences: Vec<_> = samples.iter().map(|sample| Preference::of(sample, sources)).collect();

    let mut selected = vec![false; samples.len()];
    // Selected samples that have not ended yet. Samples arrive by start time, so this stays as small as
    // the number of samples running at once.
    let mut active: Vec<usize> = Vec::new();
    for (index, sample) in samples.iter().enumerate() {
        active.retain(|&other| samples[other].end_at > sample.start_at);
        let overlaps = |other: usize| {
            samples[other].source_instance_id != sample.source_instance_id
                && samples[other].start_at < sample.end_at
        };
        let wins = active
            .iter()
            .filter(|&&other| overlaps(other))
            .all(|&other| preferences[index] < preferences[other]);
        if wins {
            active.retain(|&other| {
                let displaced = overlaps(other);
                selected[other] &= !displaced;
                !displaced
            });
            selected[index] = true;
            active.push(index);
        }
    }
    let mut selected = selected.into_iter();
    samples.retain(|_| selected.next().unwrap_or_default());
    samples
}

/// Orders samples from most to least preferred: better source, then shorter, then denser, then older.
#[derive(PartialEq, PartialOrd)]
struct Preference {
    rank: i32,
    duration: f64,
    steps_per_second: Reverse<f64>,
    id: i32,
}

impl Preference {
    fn of(sample: &StepSample, sources: &HashMap<i32, StepSource>) -> Self {
        let duration = seconds_between(sample.start_at, sample.end_at);
        Self {
            rank: sources
                .get(&sample.source_instance_id)
                .map_or(crate::metrics::UNRANKED, |source| source.rank),
            duration,
            steps_per_second: Reverse(f64::from(sample.steps) / duration),
            id: sample.id,
        }
    }
}

/// A stretch of time in which `sample` counts.
#[derive(Debug, PartialEq)]
struct Span<'a> {
    sample: &'a StepSample,
    start_at: Timestamp,
    end_at: Timestamp,
}

/// Splits the time that samples of one self-overlapping source share. The latest change wins there; the
/// sample's own interval stays the basis for how many steps a stretch holds.
fn allocate_spans<'a>(samples: &'a [StepSample], sources: &HashMap<i32, StepSource>) -> Vec<Span<'a>> {
    let mut spans = Vec::with_capacity(samples.len());
    let mut overlapping: BTreeMap<i32, Vec<&StepSample>> = BTreeMap::new();
    for sample in samples {
        if sources.get(&sample.source_instance_id).is_some_and(|source| source.overlaps_itself) {
            overlapping.entry(sample.source_instance_id).or_default().push(sample);
        } else {
            spans.push(Span { sample, start_at: sample.start_at, end_at: sample.end_at });
        }
    }
    for samples in overlapping.values() {
        sweep(samples, &mut spans);
    }
    spans
}

fn sweep<'a>(samples: &[&'a StepSample], spans: &mut Vec<Span<'a>>) {
    let mut boundaries: Vec<(Timestamp, usize)> = samples
        .iter()
        .enumerate()
        .flat_map(|(index, sample)| [(sample.start_at, index), (sample.end_at, index)])
        .collect();
    boundaries.sort_unstable();

    let mut active = BTreeSet::new();
    let mut previous = None;
    for (at, index) in boundaries {
        if let (Some(start_at), Some(&(_, _, winner))) = (previous.filter(|start| *start < at), active.last())
        {
            let sample: &StepSample = samples[winner];
            match spans.last_mut() {
                Some(last) if last.sample.id == sample.id && last.end_at == start_at => last.end_at = at,
                _ => spans.push(Span { sample, start_at, end_at: at }),
            }
        }
        let sample = samples[index];
        let key = (sample.allocation_priority, sample.id, index);
        if at == sample.start_at {
            active.insert(key);
        } else {
            active.remove(&key);
        }
        previous = Some(at);
    }
}

fn bucket_contributions(
    day_start: Timestamp,
    start_at: Timestamp,
    end_at: Timestamp,
    sample: &StepSample,
) -> impl Iterator<Item = BucketContribution> {
    let buckets_before = (start_at - day_start).num_seconds() / BUCKET.num_seconds();
    let first = day_start + BUCKET * i32::try_from(buckets_before).unwrap_or_default();
    std::iter::successors(Some(first), |bucket| Some(*bucket + BUCKET))
        .take_while(move |bucket| *bucket < end_at)
        .map(move |bucket| BucketContribution {
            sample_id: sample.id,
            source_instance_id: sample.source_instance_id,
            start_at: bucket,
            end_at: bucket + BUCKET,
            steps: steps_within(sample, bucket.max(start_at), (bucket + BUCKET).min(end_at)),
        })
}

/// The sample's steps between two instants inside it. Rounding the running total instead of each part
/// keeps the parts adding up to the sample.
fn steps_within(sample: &StepSample, from: Timestamp, to: Timestamp) -> i64 {
    let duration = seconds_between(sample.start_at, sample.end_at);
    let until = |at| round_half_up(f64::from(sample.steps) * seconds_between(sample.start_at, at) / duration);
    until(to) - until(from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::{parse_date, parse_instant};

    const GOOGLE: i32 = 1;
    const PHONE: i32 = 2;

    fn sources() -> HashMap<i32, StepSource> {
        HashMap::from([
            (GOOGLE, StepSource { rank: 0, overlaps_itself: true }),
            (PHONE, StepSource { rank: 1, overlaps_itself: false }),
        ])
    }

    fn at(time: &str) -> Timestamp {
        parse_instant(&format!("2026-01-01T{time}:00Z")).expect("instant")
    }

    fn sample(id: i32, source: i32, start: &str, end: &str, steps: i32) -> StepSample {
        StepSample {
            id,
            source_instance_id: source,
            start_at: at(start),
            end_at: at(end),
            steps,
            allocation_priority: Some(id),
        }
    }

    fn derive(samples: Vec<StepSample>) -> DaySteps {
        derive_day(parse_date("2026-01-01").expect("date"), samples, &sources())
    }

    fn ids(day: &DaySteps) -> Vec<i32> {
        day.samples.iter().map(|sample| sample.id).collect()
    }

    fn total(day: &DaySteps) -> i64 {
        day.contributions.iter().map(|part| part.steps).sum()
    }

    #[test]
    fn a_better_source_displaces_every_overlapping_sample() {
        let day = derive(vec![
            sample(1, PHONE, "08:00", "08:10", 100),
            sample(2, PHONE, "08:10", "08:20", 100),
            sample(3, GOOGLE, "08:05", "08:15", 90),
            sample(4, PHONE, "08:15", "08:30", 40),
        ]);
        assert_eq!(ids(&day), [3, 4]);
        assert_eq!(total(&day), 130);
    }

    #[test]
    fn a_worse_source_only_fills_gaps() {
        let day = derive(vec![
            sample(1, GOOGLE, "08:00", "08:30", 300),
            sample(2, PHONE, "08:20", "08:40", 200),
            sample(3, PHONE, "08:40", "08:50", 50),
        ]);
        assert_eq!(ids(&day), [1, 3]);
    }

    #[test]
    fn buckets_add_up_to_the_sample() {
        let day = derive(vec![sample(1, GOOGLE, "08:05", "08:50", 100)]);
        let steps: Vec<i64> = day.contributions.iter().map(|part| part.steps).collect();
        assert_eq!(steps, [22, 34, 33, 11]);
        assert_eq!(day.contributions[0].start_at, at("08:00"));
    }

    #[test]
    fn the_latest_google_change_wins_shared_time() {
        let mut older = sample(1, GOOGLE, "08:00", "08:20", 200);
        older.allocation_priority = Some(9);
        let day = derive(vec![older, sample(2, GOOGLE, "08:10", "08:30", 100)]);
        // Sample 1 counts in full, sample 2 only for 08:20 to 08:30.
        assert_eq!(total(&day), 250);
    }

    #[test]
    fn a_sample_across_midnight_is_split_between_the_days() {
        let mut crossing = sample(1, GOOGLE, "23:50", "23:55", 101);
        crossing.end_at = at("23:55") + TimeDelta::minutes(15);
        let first = derive(vec![crossing.clone()]);
        let second = derive_day(parse_date("2026-01-02").expect("date"), vec![crossing], &sources());
        assert_eq!((total(&first), total(&second)), (51, 50));
    }
}
