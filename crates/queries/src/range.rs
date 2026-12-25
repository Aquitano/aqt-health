use aqt_core::time::{Timestamp, Zone};
use chrono::{NaiveDate, TimeDelta};

/// Local days, both included.
#[derive(Debug, Clone, PartialEq)]
pub struct Days {
    pub first: NaiveDate,
    pub last: NaiveDate,
    pub zone: Zone,
}

impl Days {
    /// From the start of the first day to the end of the last.
    pub fn bounds(&self) -> (Timestamp, Timestamp) {
        (self.zone.day_start(self.first), self.zone.day_start(self.last + TimeDelta::days(1)))
    }

    pub fn contains(&self, date: NaiveDate) -> bool {
        self.first <= date && date <= self.last
    }

    /// The same days and those before them.
    pub fn with_days_before(&self, days: i64) -> Self {
        Self { first: self.first - TimeDelta::days(days), ..self.clone() }
    }
}
