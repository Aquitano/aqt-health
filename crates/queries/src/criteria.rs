//! Filters shared by several resources, and the SQL that lists have in common.

use aqt_core::pagination::SortOrder;
use aqt_core::time::{Timestamp, Zone};
use chrono::NaiveDate;
use sqlx::postgres::{PgArguments, PgRow};
use sqlx::query::QueryAs;
use sqlx::{AssertSqlSafe, Encode, FromRow, Postgres, Type};

use crate::page::Paging;
use crate::source::SourceFilter;

/// Filters and paging of a list sorted by a value of type `S`.
#[derive(Debug, Clone)]
pub struct ListCriteria<S> {
    pub from: Option<S>,
    /// Exclusive for timestamps, inclusive for dates.
    pub to: Option<S>,
    pub source: SourceFilter,
    pub include_source: bool,
    pub paging: Paging<S>,
}

/// A list sorted by the local dates of `zone`.
#[derive(Debug, Clone)]
pub struct LocalDateCriteria {
    pub zone: Zone,
    pub list: ListCriteria<NaiveDate>,
}

/// Filters of a summary over the time range `[from, to)`.
#[derive(Debug, Clone, Default)]
pub struct SummaryCriteria {
    pub from: Option<Timestamp>,
    pub to: Option<Timestamp>,
    pub source: SourceFilter,
    pub include_source: bool,
}

/// The source column of a list.
pub(crate) const SOURCE: &str =
    "CASE WHEN $8 THEN ROW(source.code, instance.provider_instance_id) END AS source";

pub(crate) const SOURCE_FILTER: &str =
    "($3::text IS NULL OR source.code = $3) AND ($4::text IS NULL OR instance.provider_instance_id = $4)";

/// The condition that `column` is in the time range.
pub(crate) fn within(column: &str) -> String {
    format!("{column} >= COALESCE($1, '-infinity') AND {column} < COALESCE($2, 'infinity')")
}

/// Joins the source of the rows in `table` as `source` and `instance`.
pub(crate) fn join_source(table: &str) -> String {
    format!(
        "JOIN source_instances instance ON instance.id = {table}.source_instance_id
         JOIN sources source ON source.id = instance.source_id"
    )
}

impl<S> ListCriteria<S>
where
    S: Copy + for<'q> Encode<'q, Postgres> + Type<Postgres>,
{
    /// The condition that a row comes after the cursor.
    pub(crate) fn keyset(&self, sort: &str, id: &str) -> String {
        match (self.paging.after(), self.paging.order()) {
            (None, _) => "TRUE".to_owned(),
            (Some(_), SortOrder::Asc) => format!("({sort}, {id}) > ($5, $6)"),
            (Some(_), SortOrder::Desc) => format!("({sort}, {id}) < ($5, $6)"),
        }
    }

    pub(crate) fn order_by(&self, sort: &str, id: &str) -> String {
        let order = self.paging.order().into_str();
        format!("ORDER BY {sort} {order}, {id} {order} LIMIT $7")
    }

    /// A query with `range` as `$1` and `$2`, and the parameters of the fragments above up to `$8`. The
    /// caller binds what follows.
    pub(crate) fn query<'q, T, B>(
        &'q self,
        sql: String,
        range: (Option<B>, Option<B>),
    ) -> QueryAs<'q, Postgres, T, PgArguments>
    where
        T: for<'r> FromRow<'r, PgRow>,
        B: 'q + Encode<'q, Postgres> + Type<Postgres>,
    {
        let after = self.paging.after();
        sqlx::query_as(AssertSqlSafe(sql))
            .bind(range.0)
            .bind(range.1)
            .bind(self.source.provider())
            .bind(self.source.account())
            .bind(after.map(|cursor| cursor.sort_value))
            .bind(after.map_or(0, |cursor| cursor.last_id))
            .bind(self.paging.fetch_limit())
            .bind(self.include_source)
    }
}

impl ListCriteria<Timestamp> {
    /// The condition that a row is in the time range and comes after the cursor. An index scan starts at
    /// one bound only, so the condition names the cursor or the end of the range, whichever is tighter.
    pub(crate) fn range(&self, sort: &str, id: &str) -> String {
        let after = self.paging.after().map(|cursor| cursor.sort_value);
        let keyset = self.keyset(sort, id);
        match (after, self.paging.order()) {
            (Some(after), SortOrder::Asc) if self.from.is_none_or(|from| from <= after) => {
                format!("{keyset} AND {sort} < COALESCE($2, 'infinity')")
            }
            (Some(after), SortOrder::Desc) if self.to.is_none_or(|to| after < to) => {
                format!("{keyset} AND {sort} >= COALESCE($1, '-infinity')")
            }
            _ => within(sort),
        }
    }
}

impl ListCriteria<NaiveDate> {
    /// The dates the page can hold. The cursor narrows them, so that earlier pages are not read again.
    pub(crate) fn dates(&self) -> (Option<NaiveDate>, Option<NaiveDate>) {
        let after = self.paging.after().map(|cursor| cursor.sort_value);
        match self.paging.order() {
            SortOrder::Asc => (self.from.max(after), self.to),
            SortOrder::Desc => (self.from, [self.to, after].into_iter().flatten().min()),
        }
    }
}

impl LocalDateCriteria {
    /// The instants `[from, to)` of the dates the page can hold.
    pub(crate) fn instants(&self) -> (Option<Timestamp>, Option<Timestamp>) {
        let (from, to) = self.list.dates();
        (from.map(|date| self.zone.day_start(date)), to.map(|date| self.zone.day(date).1))
    }
}
