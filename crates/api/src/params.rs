//! Query parameters.
//!
//! An endpoint reads its parameters in one place, and that reading also documents them: the OpenAPI document
//! lists whatever [`FromQuery::read`] asks an empty query for.

use std::borrow::Cow;
use std::sync::Arc;

use aqt_core::pagination::{Cursor, SortOrder};
use aqt_core::time::{Timestamp, Zone, parse_date, parse_instant};
use aqt_core::validation::{IssueCode, Issues, ValidationIssue};
use aqt_services::App;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use chrono::NaiveDate;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use utoipa::IntoParams;
use utoipa::openapi::path::{Parameter, ParameterBuilder, ParameterIn};
use utoipa::openapi::schema::{KnownFormat, ObjectBuilder, SchemaFormat, Type};
use utoipa::openapi::{Object, Required};

use crate::error::ApiError;

/// Reads the parameters of an endpoint. Every call has to read all of them, whatever their values are.
pub trait FromQuery: Sized {
    fn read(query: &mut Query<'_>) -> Self;
}

/// For endpoints without parameters. They refuse every parameter.
impl FromQuery for () {
    fn read(_: &mut Query<'_>) -> Self {}
}

/// Extracts `T` from the query string. Unknown parameters are refused, so a misspelled filter cannot widen a
/// result unnoticed.
pub struct Params<T>(pub T);

impl<T: FromQuery> FromRequestParts<Arc<App>> for Params<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, app: &Arc<App>) -> Result<Self, ApiError> {
        let mut query = Query::new(parts.uri.query().unwrap_or_default(), app.clock.now());
        let params = T::read(&mut query);
        Ok(Self(query.finish(params)?))
    }
}

impl<T: FromQuery> IntoParams for Params<T> {
    fn into_params(_: impl Fn() -> Option<ParameterIn>) -> Vec<Parameter> {
        let mut query = Query::new("", Timestamp::UNIX_EPOCH);
        T::read(&mut query);
        query.declared.iter().map(Declared::document).collect()
    }
}

/// A query string while its parameters are read. A bad value is noted as an issue and read as if it were
/// absent, so that a client learns about every issue at once.
pub struct Query<'q> {
    values: Vec<(Cow<'q, str>, Cow<'q, str>)>,
    declared: Vec<Declared>,
    issues: Issues,
    now: Timestamp,
}

struct Declared {
    name: &'static str,
    description: &'static str,
    kind: Kind,
    required: bool,
}

#[derive(Clone, Copy)]
enum Kind {
    Text,
    List,
    Choice(&'static [&'static str]),
    Instant,
    Date,
    DateOrToday,
    Zone,
    Flag,
    Integer(Limits),
    Order,
}

/// The default of an integer parameter and the range it has to stay in.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub default: u32,
    pub min: u32,
    pub max: u32,
}

impl<'q> Query<'q> {
    fn new(query: &'q str, now: Timestamp) -> Self {
        let values = form_urlencoded::parse(query.as_bytes()).collect();
        Self { values, declared: Vec::new(), issues: Issues::default(), now }
    }

    fn finish<T>(mut self, params: T) -> Result<T, Vec<ValidationIssue>> {
        let is_known = |name: &str| self.declared.iter().any(|declared| declared.name == name);
        let mut unknown: Vec<&str> =
            self.values.iter().map(|(name, _)| &**name).filter(|name| !is_known(name)).collect();
        unknown.sort_unstable();
        unknown.dedup();
        let unknown = unknown.into_iter().map(|name| {
            ValidationIssue::new(name, IssueCode::UnknownParameter, "is not a parameter of this endpoint")
        });
        self.issues.extend(unknown);
        self.issues.finish(params)
    }

    pub fn now(&self) -> Timestamp {
        self.now
    }

    pub fn refuse(&mut self, name: &'static str, code: IssueCode, message: impl Into<String>) {
        self.issues.report(name, code, message);
    }

    /// Whether the client sent a value for `name`. Blank values count as absent everywhere.
    pub fn has(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    fn find(&self, name: &str) -> Option<&str> {
        let (_, value) = self.values.iter().find(|(key, _)| key == name)?;
        (!value.trim().is_empty()).then_some(&**value)
    }

    fn take(&mut self, name: &'static str, description: &'static str, kind: Kind) -> Option<String> {
        self.declared.push(Declared { name, description, kind, required: false });
        self.find(name).map(str::to_owned)
    }

    fn parse<T>(
        &mut self,
        name: &'static str,
        description: &'static str,
        kind: Kind,
        expected: &str,
        parse: impl FnOnce(&str) -> Option<T>,
    ) -> Option<T> {
        let value = self.take(name, description, kind)?;
        let parsed = parse(&value);
        if parsed.is_none() {
            self.refuse(name, IssueCode::InvalidFormat, format!("must be {expected}"));
        }
        parsed
    }

    /// Makes the parameter read last a required one.
    ///
    /// A request without it is refused, so the default value returned here never reaches a handler.
    pub fn require<T: Default>(&mut self, value: Option<T>) -> T {
        if let Some(last) = self.declared.last_mut() {
            last.required = true;
            let name = last.name;
            if !self.has(name) {
                self.issues.push(ValidationIssue::required(name));
            }
        }
        value.unwrap_or_default()
    }

    pub fn text(&mut self, name: &'static str, description: &'static str) -> Option<String> {
        self.take(name, description, Kind::Text)
    }

    /// Reads comma-separated values.
    pub fn list(&mut self, name: &'static str, description: &'static str) -> Option<Vec<String>> {
        let list = self.take(name, description, Kind::List)?;
        Some(list.split(',').map(str::trim).filter(|item| !item.is_empty()).map(str::to_owned).collect())
    }

    pub fn choice(
        &mut self,
        name: &'static str,
        description: &'static str,
        choices: &'static [&'static str],
    ) -> Option<String> {
        self.take(name, description, Kind::Choice(choices))
    }

    pub fn instant(&mut self, name: &'static str, description: &'static str) -> Option<Timestamp> {
        self.parse(name, description, Kind::Instant, "an ISO-8601 instant", parse_instant)
    }

    pub fn date(&mut self, name: &'static str, description: &'static str) -> Option<NaiveDate> {
        self.parse(name, description, Kind::Date, "an ISO-8601 date", parse_date)
    }

    /// Reads a date, or `today` in `zone`.
    pub fn date_or_today(
        &mut self,
        name: &'static str,
        description: &'static str,
        zone: &Zone,
    ) -> Option<NaiveDate> {
        let today = zone.date_of(self.now);
        self.parse(name, description, Kind::DateOrToday, "an ISO-8601 date or today", |value| match value {
            "today" => Some(today),
            date => parse_date(date),
        })
    }

    pub fn zone(&mut self) -> Zone {
        let description = "IANA timezone that defines `today` and where each day starts. Defaults to UTC.";
        self.parse("timezone", description, Kind::Zone, "an IANA timezone", Zone::parse).unwrap_or(Zone::UTC)
    }

    pub fn flag(&mut self, name: &'static str, description: &'static str) -> bool {
        self.parse(name, description, Kind::Flag, "true or false", |value| {
            value.to_ascii_lowercase().parse().ok()
        })
        .unwrap_or_default()
    }

    pub fn integer(&mut self, name: &'static str, description: &'static str, limits: Limits) -> u32 {
        let Limits { default, min, max } = limits;
        let kind = Kind::Integer(limits);
        let value: Option<i64> =
            self.parse(name, description, kind, "an integer", |value| value.parse().ok());
        let Some(value) = value else { return default };
        let allowed = u32::try_from(value).ok().filter(|value| (min..=max).contains(value));
        allowed.unwrap_or_else(|| {
            self.refuse(name, IssueCode::OutOfRange, format!("must be between {min} and {max}"));
            default
        })
    }

    pub fn order(&mut self) -> SortOrder {
        let value = self.take("order", "Sort direction. Use desc for the newest first.", Kind::Order);
        match value.as_deref().map(str::to_ascii_lowercase).as_deref() {
            None => SortOrder::default(),
            Some("asc") => SortOrder::Asc,
            Some("desc") => SortOrder::Desc,
            Some(_) => {
                self.refuse("order", IssueCode::UnsupportedValue, "must be asc or desc");
                SortOrder::default()
            }
        }
    }

    /// Reads a cursor that a page in the same order returned.
    pub fn cursor<S: Serialize + DeserializeOwned>(&mut self, order: SortOrder) -> Option<Cursor<S>> {
        let description = "`meta.nextCursor` of the previous page. It is only valid with the same order.";
        let value = self.take("cursor", description, Kind::Text)?;
        Cursor::decode(&value, order).map_err(|issue| self.issues.push(issue)).ok()
    }
}

impl Declared {
    fn document(&self) -> Parameter {
        ParameterBuilder::new()
            .name(self.name)
            .parameter_in(ParameterIn::Query)
            .required(if self.required { Required::True } else { Required::False })
            .description(Some(self.description))
            .schema(Some(self.kind.schema()))
            .build()
    }
}

impl Kind {
    fn schema(self) -> Object {
        let text = || ObjectBuilder::new().schema_type(Type::String);
        let schema = match self {
            Self::Text => text(),
            Self::List => text().description(Some("Comma-separated values.")),
            Self::Choice(choices) => text().enum_values(Some(choices.iter().copied())),
            Self::Instant => text()
                .format(Some(SchemaFormat::KnownFormat(KnownFormat::DateTime)))
                .examples([json!("2026-04-01T00:00:00Z")]),
            Self::Date => text()
                .format(Some(SchemaFormat::KnownFormat(KnownFormat::Date)))
                .examples([json!("2026-04-02")]),
            Self::DateOrToday => text().examples([json!("today")]),
            Self::Zone => text().default(Some(json!("UTC"))).examples([json!("Europe/Berlin")]),
            Self::Flag => ObjectBuilder::new().schema_type(Type::Boolean).default(Some(json!(false))),
            Self::Integer(Limits { default, min, max }) => ObjectBuilder::new()
                .schema_type(Type::Integer)
                .default(Some(json!(default)))
                .minimum(Some(min))
                .maximum(Some(max)),
            Self::Order => text().enum_values(Some(["asc", "desc"])).default(Some(json!("asc"))),
        };
        schema.build()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    struct Example {
        day: NaiveDate,
        limit: u32,
        latest: bool,
    }

    impl FromQuery for Example {
        fn read(query: &mut Query<'_>) -> Self {
            let zone = query.zone();
            let day = query.date_or_today("date", "Day.", &zone);
            Self {
                day: query.require(day),
                limit: query.integer("limit", "Limit.", Limits { default: 5, min: 1, max: 10 }),
                latest: query.flag("latest", "Latest."),
            }
        }
    }

    fn read(text: &str) -> Result<Example, Vec<(String, String)>> {
        let mut query = Query::new(text, parse_instant("2026-04-01T22:30:00Z").expect("instant"));
        let params = Example::read(&mut query);
        query.finish(params).map_err(|issues| issues.into_iter().map(|i| (i.field, i.message)).collect())
    }

    #[test]
    fn reads_values_and_applies_defaults() {
        let day = |text| parse_date(text).expect("date");
        assert_eq!(
            read("date=today&timezone=Europe%2FVienna&latest=TRUE&limit="),
            Ok(Example { day: day("2026-04-02"), limit: 5, latest: true })
        );
        assert_eq!(
            read("date=2026-01-02&limit=10"),
            Ok(Example { day: day("2026-01-02"), limit: 10, latest: false })
        );
    }

    #[test]
    fn reports_every_issue_at_once() {
        let issues = read("limit=11&latest=yes&zone=UTC&Date=1").expect_err("invalid");
        let issues: Vec<_> =
            issues.iter().map(|(field, message)| (field.as_str(), message.as_str())).collect();
        assert_eq!(
            issues,
            [
                ("date", "is required"),
                ("limit", "must be between 1 and 10"),
                ("latest", "must be true or false"),
                ("Date", "is not a parameter of this endpoint"),
                ("zone", "is not a parameter of this endpoint"),
            ]
        );
    }

    #[test]
    fn documents_what_it_reads() {
        let parameters = Params::<Example>::into_params(|| None);
        let documented: Vec<_> =
            parameters.iter().map(|p| (&*p.name, p.required == Required::True)).collect();
        assert_eq!(documented, [("timezone", false), ("date", true), ("limit", false), ("latest", false)]);
    }
}
