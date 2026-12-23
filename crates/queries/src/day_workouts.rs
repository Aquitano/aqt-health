//! A watch, a phone and a training log can all record the same workout. A health day shows it once.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::hash::Hash;

use aqt_core::provider::GOOGLE_HEALTH;
use aqt_core::record::wire::WorkoutSet;
use aqt_core::time::Timestamp;
use indexmap::{IndexMap, IndexSet};
use serde::Serialize;
use utoipa::ToSchema;

use crate::workouts::Workout;

#[serde_with::skip_serializing_none]
#[derive(Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DayWorkoutSummary {
    /// Stored workouts of the day, before copies are merged.
    pub record_count: usize,
    pub workout_count: usize,
    /// Absent when workouts overlap, because their time would count twice.
    pub duration_seconds: Option<i64>,
}

/// Merges the copies in `workouts`, which are sorted by start.
pub(crate) fn merge_copies(
    workouts: Vec<Workout>,
    include_source: bool,
) -> (Vec<Workout>, DayWorkoutSummary) {
    let record_count = workouts.len();
    let mut windows: IndexMap<(Timestamp, Timestamp), Vec<Workout>> = IndexMap::new();
    for workout in workouts {
        windows.entry((workout.start_at, workout.end_at)).or_default().push(workout);
    }
    let mut merged: Vec<Workout> = windows.into_values().flat_map(merge_window).collect();

    let mut latest_end = None;
    for index in 0..merged.len() {
        let next_start = merged.get(index + 1).map(|next| next.start_at);
        let workout = &mut merged[index];
        let overlaps = latest_end.is_some_and(|end| workout.start_at < end)
            || next_start.is_some_and(|start| start < workout.end_at);
        workout.possible_duplicate = overlaps.then_some(true);
        latest_end = latest_end.max(Some(workout.end_at));
        if !include_source {
            workout.source = None;
            workout.also_recorded_by = None;
        }
    }
    let countable = !merged.is_empty() && merged.iter().all(|workout| workout.possible_duplicate.is_none());
    let duration_seconds = countable.then(|| merged.iter().map(|workout| workout.duration_seconds).sum());
    let summary = DayWorkoutSummary { record_count, workout_count: merged.len(), duration_seconds };
    (merged, summary)
}

/// Keeps the most detailed of the workouts that share one start and end, or all when they differ.
fn merge_window(mut workouts: Vec<Workout>) -> Vec<Workout> {
    let recordings: Vec<Recording<'_>> = workouts.iter().map(Recording::new).collect();
    if recordings.len() == 1 || conflict(&recordings) {
        return workouts;
    }
    let mut order: Vec<usize> = (0..recordings.len()).collect();
    order.sort_by_cached_key(|index| recordings[*index].preference());
    let copies = order[1..].iter().filter_map(|index| workouts[*index].source.clone()).collect();
    let mut kept = workouts.swap_remove(order[0]);
    kept.also_recorded_by = Some(copies);
    vec![kept]
}

fn conflict(recordings: &[Recording<'_>]) -> bool {
    let activities: HashSet<&str> =
        recordings.iter().filter_map(|recording| recording.activity.as_deref()).collect();
    let trains_without_activity =
        recordings.iter().any(|recording| recording.activity.is_none() && !recording.set_log.is_empty());
    let set_logs: Vec<_> =
        recordings.iter().map(|recording| &recording.set_log).filter(|log| !log.is_empty()).collect();
    recordings[0].workout.start_at == recordings[0].workout.end_at
        || distinct(recordings.iter().map(|recording| &recording.workout.source)) != recordings.len()
        || activities.len() > 1
        || (trains_without_activity && activities.iter().any(|activity| !is_lifting(activity)))
        || distinct(recordings.iter().filter_map(|recording| recording.title.as_ref())) > 1
        || distinct(recordings.iter().map(|recording| &recording.segments).filter(|names| !names.is_empty()))
            > 1
        || set_logs.windows(2).any(|pair| pair[0] != pair[1])
}

fn distinct<T: Eq + Hash>(values: impl Iterator<Item = T>) -> usize {
    values.collect::<HashSet<_>>().len()
}

fn is_lifting(activity: &str) -> bool {
    matches!(activity, "weightlifting" | "strength_training")
}

/// Titles that say nothing about the workout.
const GENERIC_TITLES: [&str; 3] = ["workout", "exercise session", "gym"];

const HEALTH_CONNECT_ACTIVITIES: [&str; 5] =
    ["biking", "running", "strength_training", "walking", "weightlifting"];

/// Backups store the exercise types of the Android platform, which differ from those of AndroidX.
fn platform_activity(activity_type: &str) -> Option<&'static str> {
    Some(match activity_type {
        "health-connect:4" => "biking",
        "health-connect:33" => "running",
        "health-connect:45" => "strength_training",
        "health-connect:53" => "walking",
        "health-connect:55" => "weightlifting",
        _ => return None,
    })
}

/// The parts of a workout that two copies must agree on.
struct Recording<'a> {
    workout: &'a Workout,
    activity: Option<String>,
    /// Present when someone chose it.
    title: Option<String>,
    set_log: Vec<(String, Vec<&'a WorkoutSet>)>,
    /// The distinct exercises of a workout without logged sets.
    segments: Vec<String>,
}

impl<'a> Recording<'a> {
    fn new(workout: &'a Workout) -> Self {
        let label = workout.title.trim().to_lowercase();
        let label_type = label.replace(' ', "_");
        let kind = workout
            .activity_type
            .as_ref()
            .map(|kind| kind.trim().to_lowercase())
            .filter(|kind| !kind.is_empty());
        let activity = match &kind {
            Some(kind) => Some(platform_activity(kind).unwrap_or(kind).to_owned()),
            None => {
                Some(label_type.clone()).filter(|kind| HEALTH_CONNECT_ACTIVITIES.contains(&kind.as_str()))
            }
        };
        let from_google = workout.source.as_ref().is_some_and(|source| source.provider == GOOGLE_HEALTH);
        // Google fills in a localized name for every type but `other`.
        let chosen = activity.as_ref() != Some(&label_type)
            && match &kind {
                Some(kind) if from_google => kind == "other",
                _ => !GENERIC_TITLES.contains(&label.as_str()),
            };
        let mut set_log = Vec::new();
        let mut segments = IndexSet::new();
        for exercise in &workout.exercises {
            let name = exercise.title.trim().to_lowercase();
            let sets: Vec<_> = exercise.sets.iter().filter(|set| set.kind != "segment").collect();
            if sets.is_empty() {
                segments.insert(name);
            } else {
                set_log.push((name, sets));
            }
        }
        if !set_log.is_empty() {
            segments.clear();
        }
        let segments = segments.into_iter().collect();
        Self { workout, activity, title: chosen.then_some(label), set_log, segments }
    }

    /// Sorts the recording with the most detail first.
    fn preference(&self) -> impl Ord + use<> {
        let sets = || self.set_log.iter().flat_map(|(_, sets)| sets);
        let source = self.workout.source.as_ref();
        (
            Reverse(sets().filter(|set| set.weight_kg.is_some() && set.reps.is_some()).count()),
            Reverse(sets().filter(|set| set.reps.is_some()).count()),
            Reverse(sets().count()),
            Reverse(self.workout.set_count),
            Reverse(self.workout.exercises.len()),
            source.map(|source| (source.provider.clone(), source.provider_instance_id.clone())),
        )
    }
}
