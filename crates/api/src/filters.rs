//! The query parameters that several read endpoints share.

use aqt_core::provider::ProviderCode;
use aqt_core::time::{Timestamp, Zone};
use aqt_core::validation::IssueCode;
use aqt_queries::criteria::{ListCriteria, LocalDateCriteria, SummaryCriteria};
use aqt_queries::page::Paging;
use aqt_queries::source::SourceFilter;
use chrono::NaiveDate;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::params::{FromQuery, Limits, Query};

const PAGE_SIZE: Limits = Limits { default: 500, min: 1, max: 5000 };

impl FromQuery for SourceFilter {
    fn read(query: &mut Query<'_>) -> Self {
        let provider = query.text("provider", "Only records of this provider.");
        Self {
            provider: provider.as_deref().map(ProviderCode::new),
            provider_instance_id: query.text("providerInstanceId", "Only records of this provider account."),
        }
    }
}

/// A list of records with a time. `latest=true` returns only the newest one.
impl FromQuery for ListCriteria<Timestamp> {
    fn read(query: &mut Query<'_>) -> Self {
        let (from, to) = instants(query);
        Self {
            from,
            to,
            source: SourceFilter::read(query),
            include_source: include_source(query),
            paging: latest_or_page(query),
        }
    }
}

/// A list by local date.
impl FromQuery for LocalDateCriteria {
    fn read(query: &mut Query<'_>) -> Self {
        let zone = query.zone();
        let (from, to) = dates(query, &zone);
        let list = ListCriteria {
            from,
            to,
            source: SourceFilter::read(query),
            include_source: include_source(query),
            paging: page(query),
        };
        Self { zone, list }
    }
}

impl FromQuery for SummaryCriteria {
    fn read(query: &mut Query<'_>) -> Self {
        let (from, to) = instants(query);
        Self { from, to, source: SourceFilter::read(query), include_source: include_source(query) }
    }
}

pub fn include_source(query: &mut Query<'_>) -> bool {
    query.flag("includeSource", "Name the provider account that each item came from. Defaults to false.")
}

/// The range `[from, to)`.
pub fn instants(query: &mut Query<'_>) -> (Option<Timestamp>, Option<Timestamp>) {
    let from = query.instant("from", "Inclusive start as an ISO-8601 timestamp with a UTC offset.");
    let to = query.instant("to", "Exclusive end as an ISO-8601 timestamp with a UTC offset.");
    if from.zip(to).is_some_and(|(from, to)| from >= to) {
        query.refuse("from", IssueCode::InvalidRange, "must be before to");
    }
    (from, to)
}

/// An inclusive range of dates, or the single `date`.
pub fn dates(query: &mut Query<'_>, zone: &Zone) -> (Option<NaiveDate>, Option<NaiveDate>) {
    let date = "One date or `today`. It cannot be combined with fromDate or toDate.";
    let date = query.date_or_today("date", date, zone);
    let from = query.date("fromDate", "Inclusive first date.");
    let to = query.date("toDate", "Inclusive last date.");
    require_ordered(query, from, to);
    if query.has("date") && (query.has("fromDate") || query.has("toDate")) {
        query.refuse("date", IssueCode::InvalidState, "cannot be combined with fromDate or toDate");
    }
    (date.or(from), date.or(to))
}

pub fn require_ordered(query: &mut Query<'_>, from: Option<NaiveDate>, to: Option<NaiveDate>) {
    if from.zip(to).is_some_and(|(from, to)| from > to) {
        query.refuse("fromDate", IssueCode::InvalidRange, "must be on or before toDate");
    }
}

pub fn page<S: Serialize + DeserializeOwned>(query: &mut Query<'_>) -> Paging<S> {
    let order = query.order();
    let limit = query.integer("limit", "Maximum number of items.", PAGE_SIZE);
    Paging::Page { limit, order, after: query.cursor(order) }
}

pub fn latest_or_page<S: Serialize + DeserializeOwned>(query: &mut Query<'_>) -> Paging<S> {
    let latest = "Return only the newest matching item. It cannot be combined with limit, order or cursor.";
    let latest = query.flag("latest", latest);
    let page = page(query);
    if !latest {
        return page;
    }
    for name in ["limit", "order", "cursor"] {
        if query.has(name) {
            query.refuse(name, IssueCode::InvalidState, "cannot be combined with latest=true");
        }
    }
    Paging::Latest
}
