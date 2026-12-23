use std::collections::HashSet;

use aqt_core::time::Timestamp;
use aqt_core::validation::{IssueCode, Issues};
use aqt_providers::{DataType, ProviderInfo, Window, Windowing};
use chrono::TimeDelta;

use super::SyncRequest;
use crate::Error;
use crate::providers::KnownProvider;

pub(super) fn validate_data_types(info: &ProviderInfo, request: &SyncRequest) -> Result<(), Error> {
    let mut issues = Issues::default();
    for (index, code) in request.data_types.iter().flatten().enumerate() {
        if info.data_type(code).is_none() {
            let message = format!("unsupported {} data type", info.display_name);
            issues.report(format!("dataTypes[{index}]"), IssueCode::UnsupportedValue, message);
        }
    }
    issues.finish(()).map_err(Error::Validation)
}

/// The windows to fetch, one data type after the other. `granted` holds what the account gave access to.
pub(super) fn windows(
    provider: &KnownProvider,
    request: &SyncRequest,
    granted: Vec<&'static DataType>,
) -> Result<Vec<Window>, Error> {
    let info = provider.info();
    let requested = match request.data_types.as_deref() {
        None | Some([]) => granted,
        Some(codes) => {
            let mut seen = HashSet::new();
            let requested: Vec<_> = codes
                .iter()
                .filter(|code| seen.insert(*code))
                .filter_map(|code| info.data_type(code))
                .collect();
            let missing: Vec<&str> = requested
                .iter()
                .filter(|wanted| !granted.contains(wanted))
                .map(|wanted| wanted.code)
                .collect();
            if !missing.is_empty() {
                return Err(reconnect(provider, &format!("access to {}", missing.join(", "))));
            }
            requested
        }
    };
    if requested.is_empty() {
        return Err(reconnect(provider, "read access"));
    }
    let page_size = request.page_size.and_then(|size| u32::try_from(size).ok());
    let windows = requested.into_iter().flat_map(|data_type| {
        ranges(data_type.windowing, request.from, request.to).into_iter().map(move |(from, to)| Window {
            data_type,
            from,
            to,
            page_size,
        })
    });
    Ok(windows.collect())
}

fn reconnect(provider: &KnownProvider, wanted: &str) -> Error {
    let message = format!("Reconnect {} to grant {wanted}", provider.info().display_name);
    Error::conflict(provider.error_code("needs_reauth"), message)
}

/// Days start at midnight UTC, so a completed day has the same window whenever it is synced.
fn ranges(windowing: Windowing, from: Timestamp, to: Timestamp) -> Vec<(Timestamp, Timestamp)> {
    if windowing == Windowing::FullRange {
        return vec![(from, to)];
    }
    let first_day = super::utc_day_start(from.date_naive());
    std::iter::successors(Some(first_day), |day| Some(*day + TimeDelta::days(1)))
        .take_while(|day| *day < to)
        .map(|day| {
            let start = if windowing == Windowing::ClippedUtcDays { day.max(from) } else { day };
            (start, to.min(day + TimeDelta::days(1)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use aqt_core::time::parse_instant;

    use super::*;

    #[test]
    fn days_start_at_midnight_and_only_clipped_ones_respect_the_requested_start() {
        let at = |value: &str| parse_instant(value).expect("instant");
        let (from, to) = (at("2026-01-01T06:00:00Z"), at("2026-01-02T12:00:00Z"));
        let midnight = at("2026-01-02T00:00:00Z");
        let day_start = at("2026-01-01T00:00:00Z");
        assert_eq!(ranges(Windowing::UtcDays, from, to), [(day_start, midnight), (midnight, to)]);
        assert_eq!(ranges(Windowing::ClippedUtcDays, from, to), [(from, midnight), (midnight, to)]);
        assert_eq!(ranges(Windowing::FullRange, from, to), [(from, to)]);
        assert_eq!(ranges(Windowing::UtcDays, day_start, midnight), [(day_start, midnight)]);
    }
}
