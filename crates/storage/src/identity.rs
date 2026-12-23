//! SQL that decides whether two rows of the event log are versions of the same record.

use std::fmt::Write;
use std::sync::LazyLock;

use aqt_core::metrics::SCALAR_METRICS;
use aqt_core::provider::{GOOGLE_HEALTH, HEVY, ProviderCode};

/// A provider can reuse one ID for several metrics or data types, so those are part of the identity.
pub(crate) fn same_record(left: &str, right: &str) -> String {
    let (left_context, right_context) = (scalar_context(left), scalar_context(right));
    format!(
        "(CASE {right}.record_type
            WHEN 'scalar' THEN {left}.normalized_record_json->>'metricType' = {right}.normalized_record_json->>'metricType'
                AND {left_context} = {right_context}
                AND COALESCE({left}.normalized_record_json->>'segment', '') = COALESCE({right}.normalized_record_json->>'segment', '')
            WHEN 'daily_metric' THEN {left}.normalized_record_json->>'metricType' = {right}.normalized_record_json->>'metricType'
            WHEN 'data_point' THEN {left}.normalized_record_json->>'dataType' = {right}.normalized_record_json->>'dataType'
            ELSE TRUE
        END)"
    )
}

/// The context a scalar record is stored with. A metric with contexts gets `unknown` when it names none.
pub(crate) fn scalar_context(alias: &str) -> String {
    static WITH_CONTEXT: LazyLock<String> = LazyLock::new(|| {
        let mut list = String::new();
        for metric in SCALAR_METRICS.iter().filter(|metric| metric.contexts.is_some()) {
            let separator = if list.is_empty() { "" } else { "," };
            let _ = write!(list, "{separator}'{}'", metric.metric_type);
        }
        list
    });
    format!(
        "COALESCE({alias}.normalized_record_json->>'context', \
         CASE WHEN {alias}.normalized_record_json->>'metricType' IN ({}) THEN 'unknown' ELSE '' END)",
        *WITH_CONTEXT
    )
}

/// Orders the versions of a record. Hevy workouts can move between days and Google sends edit times, so
/// their change times decide before the order of arrival. A Google response without an edit time must not
/// undo a dated edit.
pub(crate) fn version(alias: &str, provider: &ProviderCode) -> String {
    match provider.as_str() {
        HEVY => format!("(COALESCE({alias}.provider_changed_at, {alias}.created_at), {alias}.id)"),
        GOOGLE_HEALTH => {
            format!("(COALESCE({alias}.provider_changed_at, '-infinity'::timestamptz), {alias}.id)")
        }
        _ => format!("{alias}.id"),
    }
}
