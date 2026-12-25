use std::borrow::Cow;
use std::sync::Arc;

use chrono::{
    DateTime, Datelike, FixedOffset, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, Offset, SecondsFormat,
    SubsecRound, TimeDelta, TimeZone, Utc,
};
use chrono_tz::Tz;

pub type Timestamp = DateTime<Utc>;

/// The source of the current time. Tests pass a fixed one.
#[derive(Clone)]
pub struct Clock(Arc<dyn Fn() -> Timestamp + Send + Sync>);

impl Clock {
    /// The current time to the microsecond, which is what PostgreSQL stores.
    pub fn system() -> Self {
        Self::from_fn(|| Utc::now().trunc_subsecs(6))
    }

    pub fn fixed(at: Timestamp) -> Self {
        Self::from_fn(move || at)
    }

    pub fn from_fn(now: impl Fn() -> Timestamp + Send + Sync + 'static) -> Self {
        Self(Arc::new(now))
    }

    pub fn now(&self) -> Timestamp {
        (self.0)()
    }
}

/// Parses an ISO-8601 instant with a `Z` or numeric offset.
pub fn parse_instant(value: &str) -> Option<Timestamp> {
    DateTime::parse_from_rfc3339(value).ok().map(|instant| instant.to_utc())
}

/// Writes an instant the way it appears in JSON: UTC, with the shortest fraction that keeps its value.
pub fn format_instant(value: Timestamp) -> String {
    value.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

/// Parses a `YYYY-MM-DD` date.
pub fn parse_date(value: &str) -> Option<NaiveDate> {
    // chrono also accepts signs, spaces and missing zeros.
    let is_iso = |date: &NaiveDate| (0..=9999).contains(&date.year()) && date.to_string() == value;
    value.parse().ok().filter(is_iso)
}

/// Midnight UTC at the start of `date`.
pub fn utc_day_start(date: NaiveDate) -> Timestamp {
    date.and_time(NaiveTime::MIN).and_utc()
}

/// The UTC day `[start, end)` of `date`.
pub fn utc_day(date: NaiveDate) -> (Timestamp, Timestamp) {
    let start = utc_day_start(date);
    (start, start + TimeDelta::days(1))
}

/// Seconds from `start` to `end`, with the fraction.
pub fn seconds_between(start: Timestamp, end: Timestamp) -> f64 {
    let duration = end - start;
    duration.num_seconds() as f64 + f64::from(duration.subsec_nanos()) / 1e9
}

/// A caller's timezone: an IANA region or a fixed offset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Zone {
    Named(Tz),
    Fixed { id: String, offset: FixedOffset },
}

impl Zone {
    pub const UTC: Self = Self::Named(Tz::UTC);

    /// Accepts region names such as `Europe/Vienna`, `Z`, offsets such as `+02:00`, and prefixed offsets
    /// such as `UTC+2`.
    pub fn parse(value: &str) -> Option<Self> {
        if value == "Z" {
            return Some(Self::Fixed { id: "Z".into(), offset: Utc.fix() });
        }
        if let Ok(zone) = value.parse::<Tz>() {
            return Some(Self::Named(zone));
        }
        let prefix = ["UTC", "GMT", "UT"].into_iter().find(|prefix| value.starts_with(prefix)).unwrap_or("");
        let offset = parse_offset(&value[prefix.len()..])?;
        let id = match (prefix, offset.local_minus_utc()) {
            ("", 0) => "Z".to_owned(),
            (prefix, 0) => prefix.to_owned(),
            (prefix, _) => format!("{prefix}{offset}"),
        };
        Some(Self::Fixed { id, offset })
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Named(zone) => zone.name(),
            Self::Fixed { id, .. } => id,
        }
    }

    /// The name PostgreSQL's `AT TIME ZONE` takes. It reads offsets the POSIX way, where a positive
    /// number lies west of Greenwich, so a fixed offset is negated.
    pub fn sql_name(&self) -> Cow<'static, str> {
        match self {
            Self::Named(zone) => zone.name().into(),
            Self::Fixed { offset, .. } => {
                let west = FixedOffset::west_opt(offset.local_minus_utc()).unwrap_or(Utc.fix());
                format!("UTC{west}").into()
            }
        }
    }

    pub fn date_of(&self, instant: Timestamp) -> NaiveDate {
        match self {
            Self::Named(zone) => instant.with_timezone(zone).date_naive(),
            Self::Fixed { offset, .. } => instant.with_timezone(offset).date_naive(),
        }
    }

    /// The first instant of `date`. Where midnight is skipped by a clock change this is the first instant
    /// after the gap; where it happens twice this is the earlier one.
    pub fn day_start(&self, date: NaiveDate) -> Timestamp {
        self.resolve(date.and_time(NaiveTime::MIN))
    }

    /// The local day `[start, end)` of `date`, which is 23 or 25 hours long on a clock change.
    pub fn day(&self, date: NaiveDate) -> (Timestamp, Timestamp) {
        (self.day_start(date), self.day_start(date + TimeDelta::days(1)))
    }

    fn resolve(&self, local: NaiveDateTime) -> Timestamp {
        match self {
            Self::Named(zone) => resolve_local(zone, local),
            Self::Fixed { offset, .. } => resolve_local(offset, local),
        }
    }
}

fn resolve_local<Z: TimeZone>(zone: &Z, local: NaiveDateTime) -> Timestamp {
    match zone.from_local_datetime(&local) {
        LocalResult::Single(at) | LocalResult::Ambiguous(at, _) => at.to_utc(),
        // No zone skips more than a day, so the offset a day earlier is the one before the gap.
        LocalResult::None => {
            let before = zone.offset_from_utc_datetime(&(local - TimeDelta::days(1))).fix();
            (local - before).and_utc()
        }
    }
}

/// `+h`, `+hh`, `+hh:mm` or `+hhmm`, with either sign.
fn parse_offset(value: &str) -> Option<FixedOffset> {
    let (sign, digits) = match value.split_at_checked(1)? {
        ("+", digits) => (1, digits),
        ("-", digits) => (-1, digits),
        _ => return None,
    };
    let (hours, minutes) = match digits.len() {
        1 | 2 => (digits, "0"),
        4 => digits.split_at_checked(2)?,
        5 => digits.split_once(':')?,
        _ => return None,
    };
    let number =
        |text: &str| text.bytes().all(|b| b.is_ascii_digit()).then(|| text.parse::<i32>().ok()).flatten();
    let (hours, minutes) = (number(hours)?, number(minutes)?);
    let seconds = hours * 3600 + minutes * 60;
    const MAX_OFFSET_SECONDS: i32 = 18 * 3600;
    (minutes < 60 && seconds <= MAX_OFFSET_SECONDS).then(|| FixedOffset::east_opt(sign * seconds)).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(value: &str) -> Timestamp {
        parse_instant(value).expect("test instant")
    }

    fn day(value: &str) -> NaiveDate {
        parse_date(value).expect("test date")
    }

    #[test]
    fn serializes_instants_with_the_shortest_fraction() {
        let json = |value| serde_json::to_string(&at(value)).expect("json");
        assert_eq!(json("2026-01-02T03:04:05+02:00"), r#""2026-01-02T01:04:05Z""#);
        assert_eq!(json("2026-01-02T03:04:05.120Z"), r#""2026-01-02T03:04:05.120Z""#);
        assert_eq!(json("2026-01-02T03:04:05.123456Z"), r#""2026-01-02T03:04:05.123456Z""#);
    }

    #[test]
    fn rejects_dates_that_are_not_iso() {
        for value in ["2026-1-5", "2026 -1-05", "+2026-1-01", "2026-02-30", "+12026-01-01"] {
            assert_eq!(parse_date(value), None, "{value}");
        }
        assert!(parse_date("2026-02-28").is_some());
    }

    #[test]
    fn names_fixed_offsets_like_the_public_api_does() {
        let id = |value| Zone::parse(value).map(|zone| zone.id().to_owned());
        assert_eq!(id("Europe/Vienna").as_deref(), Some("Europe/Vienna"));
        assert_eq!(id("Z").as_deref(), Some("Z"));
        assert_eq!(id("+02").as_deref(), Some("+02:00"));
        assert_eq!(id("UTC+2").as_deref(), Some("UTC+02:00"));
        assert_eq!(id("europe/vienna"), None);
        assert_eq!(id("+19:00"), None);
        assert_eq!(id("Mars"), None);
    }

    #[test]
    fn day_bounds_follow_clock_changes() {
        let vienna = Zone::parse("Europe/Vienna").expect("zone");
        assert_eq!(vienna.day(day("2026-03-29")), (at("2026-03-28T23:00:00Z"), at("2026-03-29T22:00:00Z")));
        // Beirut skips from 00:00 to 01:00, so the day starts at the first instant after the gap.
        let beirut = Zone::parse("Asia/Beirut").expect("zone");
        assert_eq!(beirut.day_start(day("2024-03-31")), at("2024-03-30T22:00:00Z"));
        // Havana repeats 00:00 to 01:00, so the day starts at the earlier midnight.
        let havana = Zone::parse("America/Havana").expect("zone");
        assert_eq!(havana.day_start(day("2024-11-03")), at("2024-11-03T04:00:00Z"));
    }
}
