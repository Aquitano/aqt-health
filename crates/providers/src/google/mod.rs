mod read;
#[cfg(test)]
mod tests;
mod types;

use std::sync::LazyLock;
use std::time::Duration;

use aqt_core::facts::{Normalized, Request};
use aqt_core::provider::GOOGLE_HEALTH;
use aqt_core::time::{format_instant, utc_day_start};
use async_trait::async_trait;
use chrono::{Datelike, NaiveDate, TimeDelta};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};

use self::types::{Endpoint, GoogleType, TYPES, Time};
use crate::api::{Api, Refusal, Service, check_http_status};
use crate::json::Fields;
use crate::oauth::{Dialect, TokenAnswer};
use crate::{Access, Answer, ErrorKind, OAuth2, OAuthSettings, Page, Provider, ProviderError, Stream, days};

/// Narrower families drop real data, such as scale weights written through Health Connect.
const ALL_SOURCES: &str = "users/me/dataSourceFamilies/all-sources";

static SERVICE: Service = Service {
    name: "Google Health",
    // An app that Google has not verified gets 2.5 requests per second.
    interval: Duration::from_millis(400),
    check,
};

static DIALECT: Dialect = Dialect {
    name: "Google",
    scope: types::all_scopes,
    // Google only sends a refresh token for offline access that was just consented to.
    authorization_parameters: &[("access_type", "offline"), ("prompt", "consent")],
    token_parameters: &[],
    default_lifetime: Duration::from_secs(3600),
    read: read_tokens,
    // The answer names no user, and the server belongs to one person.
    account: |_| Some("me".to_owned()),
};

static STREAMS: LazyLock<Vec<Stream>> = LazyLock::new(|| {
    TYPES.iter().map(|google| Stream { code: google.code, fetching: google.fetching }).collect()
});

pub struct Google {
    api: Api,
    oauth: OAuth2,
}

impl Google {
    pub fn new(http: Client, base_url: &str, settings: OAuthSettings) -> Self {
        Self { api: Api::new(http.clone(), base_url, &SERVICE), oauth: OAuth2::new(http, settings, &DIALECT) }
    }

    async fn read_points(
        &self,
        google: &GoogleType,
        time: Time,
        (first, last): (NaiveDate, NaiveDate),
        token: &str,
    ) -> Result<Vec<Page>, ProviderError> {
        let (version, operation) = match google.endpoint {
            Endpoint::Listed(_) => ("v4", "dataPoints"),
            Endpoint::BetaListed(_) => ("v4beta", "dataPoints"),
            Endpoint::BetaReconciled(_) => ("v4beta", "dataPoints:reconcile"),
            _ => ("v4", "dataPoints:reconcile"),
        };
        let path = format!("{version}/users/me/dataTypes/{}/{operation}", google.code);
        let filter = filter(google.code, time, first, last);
        let query = [("filter", &*filter), ("dataSourceFamily", ALL_SOURCES)];
        self.read_pages(&path, &query, google.page_size, token).await
    }

    async fn read_pages(
        &self,
        path: &str,
        query: &[(&str, &str)],
        page_size: u32,
        token: &str,
    ) -> Result<Vec<Page>, ProviderError> {
        let page_size = page_size.to_string();
        let call = |cursor: Option<&str>| {
            let cursor: Vec<_> = cursor.map(|cursor| ("pageToken", cursor)).into_iter().collect();
            self.api.get(path).bearer(token).query(query).query(&[("pageSize", &page_size)]).query(&cursor)
        };
        self.api.read_pages(call, next_page).await
    }

    async fn roll_up(
        &self,
        google: &GoogleType,
        (first, last): (NaiveDate, NaiveDate),
        token: &str,
    ) -> Result<Vec<Page>, ProviderError> {
        let date = |date: NaiveDate| json!({"year": date.year(), "month": date.month(), "day": date.day()});
        let body = json!({
            "range": {"start": {"date": date(first)}, "end": {"date": date(last + TimeDelta::days(1))}},
            "windowSizeDays": 1,
            "dataSourceFamily": ALL_SOURCES,
        });
        let path = format!("v4/users/me/dataTypes/{}/dataPoints:dailyRollUp", google.data_type());
        Ok(vec![self.api.post(&path).bearer(token).json(&body).page().await?])
    }

    /// Fetches the workouts of the days, and then the track of each one that was recorded with GPS.
    async fn read_tracks(
        &self,
        (first, last): (NaiveDate, NaiveDate),
        token: &str,
    ) -> Result<Vec<Page>, ProviderError> {
        let workouts = GoogleType::find(read::EXERCISE).expect("workouts are one of the types");
        let mut pages = self.read_points(workouts, Time::LocalStart, (first, last), token).await?;
        for id in read::workouts_with_track(&pages, first..=last)? {
            let path = read::track_path(&id);
            match self.api.get(&path).bearer(token).query(&[("alt", "media")]).text_page().await {
                Err(error) if error.kind == ErrorKind::NotFound => {}
                page => pages.push(page?),
            }
        }
        Ok(pages)
    }
}

#[async_trait]
impl Provider for Google {
    fn code(&self) -> &'static str {
        GOOGLE_HEALTH
    }

    fn name(&self) -> &'static str {
        SERVICE.name
    }

    fn streams(&self) -> &'static [Stream] {
        &STREAMS
    }

    fn access(&self) -> Access<'_> {
        Access::OAuth(&self.oauth)
    }

    fn granted(&self, scope: &str) -> Vec<&'static str> {
        let scopes: Vec<&str> = scope.split(' ').collect();
        TYPES.iter().filter(|google| google.is_granted(&scopes)).map(|google| google.code).collect()
    }

    async fn fetch(&self, stream: &str, request: &Request, token: &str) -> Result<Vec<Page>, ProviderError> {
        let google = find(stream)?;
        match google.endpoint {
            Endpoint::Reconciled(time)
            | Endpoint::Listed(time)
            | Endpoint::BetaReconciled(time)
            | Endpoint::BetaListed(time) => self.read_points(google, time, days(request)?, token).await,
            Endpoint::DailyRollUp => self.roll_up(google, days(request)?, token).await,
            Endpoint::Tracks => self.read_tracks(days(request)?, token).await,
            Endpoint::Account { optional } => {
                let path = format!("v4/users/me/{}", google.field());
                match self.api.get(&path).bearer(token).page().await {
                    Err(error) if optional && error.kind == ErrorKind::NotFound => Ok(Vec::new()),
                    page => Ok(vec![page?]),
                }
            }
            Endpoint::PairedDevices => {
                let path = format!("v4/users/me/{}", google.field());
                self.read_pages(&path, &[], google.page_size, token).await
            }
        }
    }

    fn normalize(&self, stream: &str, answer: &Answer) -> Result<Normalized, ProviderError> {
        read::read(find(stream)?, answer)
    }
}

fn find(stream: &str) -> Result<&'static GoogleType, ProviderError> {
    GoogleType::find(stream)
        .ok_or_else(|| ProviderError::new(ErrorKind::Rejected, format!("Google Health has no {stream}")))
}

fn filter(code: &str, time: Time, first: NaiveDate, last: NaiveDate) -> String {
    let field = match time {
        Time::Start | Time::OpenStart => "interval.start_time",
        Time::End => "interval.end_time",
        Time::Sample => "sample_time.physical_time",
        Time::Date => "date",
        Time::LocalStart => "interval.civil_start_time",
    };
    let field = format!("{}.{field}", code.replace('-', "_"));
    let after = last + TimeDelta::days(1);
    let (start, end) = match time {
        Time::OpenStart => return format!(r#"{field} >= "{}""#, format_instant(utc_day_start(first))),
        Time::Start | Time::End | Time::Sample => {
            (format_instant(utc_day_start(first)), format_instant(utc_day_start(after)))
        }
        Time::Date => (first.to_string(), after.to_string()),
        Time::LocalStart => {
            ((first - TimeDelta::days(1)).to_string(), (after + TimeDelta::days(1)).to_string())
        }
    };
    format!(r#"{field} >= "{start}" AND {field} < "{end}""#)
}

fn next_page(page: &str) -> serde_json::Result<Option<String>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Page {
        next_page_token: Option<String>,
    }
    Ok(serde_json::from_str::<Page>(page)?.next_page_token.filter(|token| !token.is_empty()))
}

fn check(status: StatusCode, body: &str) -> Result<(), Refusal> {
    check_http_status(status).map_err(|refusal| {
        let answer = serde_json::from_str::<Value>(body).unwrap_or_default();
        let detail = answer.object("error").and_then(|error| error.text("message")).map(str::to_owned);
        Refusal { detail, ..refusal }
    })
}

fn read_tokens(status: StatusCode, body: &str) -> Result<TokenAnswer, ErrorKind> {
    if status.is_success() {
        return serde_json::from_str(body).map_err(|_| ErrorKind::InvalidAnswer);
    }
    let answer = serde_json::from_str::<Value>(body).unwrap_or_default();
    Err(match answer.text("error") {
        Some("invalid_grant") => ErrorKind::CredentialsRefused,
        _ if status.is_server_error() => ErrorKind::Unavailable,
        _ => ErrorKind::Rejected,
    })
}
