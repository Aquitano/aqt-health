mod read;
#[cfg(test)]
mod tests;

use std::time::Duration;

use aqt_core::facts::{Normalized, Request};
use aqt_core::provider::WITHINGS;
use aqt_core::time::utc_day_start;
use async_trait::async_trait;
use chrono::{NaiveDate, TimeDelta, Utc};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use serde_json::Value;

use crate::api::{Api, Refusal, Service, check_http_status};
use crate::oauth::{Dialect, TokenAnswer};
use crate::{
    Access, Answer, ErrorKind, Fetching, OAuth2, OAuthSettings, Page, Provider, ProviderError, Stream, days,
};

const ACTIVITY: &str = "activity";
const MEASURES: &str = "measures";
const SLEEP_SUMMARY: &str = "sleep-summary";
const SLEEP: &str = "sleep";

static STREAMS: &[Stream] = &[
    Stream { code: ACTIVITY, fetching: Fetching::Days(31) },
    Stream { code: MEASURES, fetching: Fetching::Days(31) },
    Stream { code: SLEEP_SUMMARY, fetching: Fetching::Days(31) },
    // One request per day, and two more for the days around them.
    Stream { code: SLEEP, fetching: Fetching::Days(7) },
];

static SERVICE: Service = Service { name: "Withings", interval: Duration::from_millis(500), check };

static DIALECT: Dialect = Dialect {
    name: "Withings",
    scope: || "user.info,user.metrics,user.activity".to_owned(),
    authorization_parameters: &[],
    token_parameters: &[("action", "requesttoken")],
    default_lifetime: Duration::from_secs(10_800),
    read: read_tokens,
    account: |answer| match answer.userid.as_ref()? {
        Value::String(id) => Some(id.clone()).filter(|id| !id.trim().is_empty()),
        Value::Number(id) => Some(id.to_string()),
        _ => None,
    },
};

/// The measure types that [`read`] knows. Withings would send others that nothing reads.
const MEASURE_TYPES: &str = "1,4,5,6,8,9,10,11,12,54,71,76,77,88,91,123,155,168,169,170,173,174,175,226";
const ACTIVITY_FIELDS: &str =
    "steps,distance,elevation,soft,moderate,intense,active,calories,totalcalories,hr_average";
const SLEEP_FIELDS: &str = "hr,rr,rmssd";
const SLEEP_SUMMARY_FIELDS: &str = "total_timeinbed,total_sleep_time,asleepduration,lightsleepduration,\
    remsleepduration,deepsleepduration,sleep_efficiency,sleep_latency,durationtosleep,wakeup_latency,\
    durationtowakeup,wakeupduration,wakeupcount,waso,nb_rem_episodes,out_of_bed_count,apnea_hypopnea_index,\
    hr_average,hr_min,hr_max,rr_average,rr_min,rr_max,breathing_quality_assessment,snoring,\
    snoringepisodecount,sleep_score,mvt_score_avg,rmssd_start_avg";

pub struct Withings {
    api: Api,
    oauth: OAuth2,
}

impl Withings {
    pub fn new(http: Client, base_url: &str, settings: OAuthSettings) -> Self {
        Self { api: Api::new(http.clone(), base_url, &SERVICE), oauth: OAuth2::new(http, settings, &DIALECT) }
    }

    async fn read_pages(
        &self,
        path: &str,
        action: &str,
        parameters: &[(&str, &str)],
        token: &str,
    ) -> Result<Vec<Page>, ProviderError> {
        let call = |cursor: Option<&str>| {
            let mut form = vec![("action", action)];
            form.extend_from_slice(parameters);
            form.extend(cursor.map(|cursor| ("offset", cursor)));
            self.api.post(path).bearer(token).form(&form)
        };
        self.api.read_pages(call, next_page).await
    }

    /// The endpoint silently answers for one day of a longer range. The days around the requested ones show
    /// where a night at the edge really starts and ends.
    async fn read_sleep(
        &self,
        first: NaiveDate,
        last: NaiveDate,
        token: &str,
    ) -> Result<Vec<Page>, ProviderError> {
        let mut pages = Vec::new();
        let mut day = first - TimeDelta::days(1);
        let end = (last + TimeDelta::days(1)).min(Utc::now().date_naive());
        while day <= end {
            let (start, end) = seconds(day, day);
            let parameters = [("startdate", &*start), ("enddate", &*end), ("data_fields", SLEEP_FIELDS)];
            pages.extend(self.read_pages("v2/sleep", "get", &parameters, token).await?);
            day += TimeDelta::days(1);
        }
        Ok(pages)
    }
}

#[async_trait]
impl Provider for Withings {
    fn code(&self) -> &'static str {
        WITHINGS
    }

    fn name(&self) -> &'static str {
        SERVICE.name
    }

    fn streams(&self) -> &'static [Stream] {
        STREAMS
    }

    fn access(&self) -> Access<'_> {
        Access::OAuth(&self.oauth)
    }

    async fn fetch(&self, stream: &str, request: &Request, token: &str) -> Result<Vec<Page>, ProviderError> {
        let (first, last) = days(request)?;
        match stream {
            ACTIVITY => {
                let (first, last) = (first.to_string(), last.to_string());
                let parameters =
                    [("startdateymd", &*first), ("enddateymd", &*last), ("data_fields", ACTIVITY_FIELDS)];
                self.read_pages("v2/measure", "getactivity", &parameters, token).await
            }
            MEASURES => {
                let (start, end) = seconds(first, last);
                let parameters = [
                    ("meastypes", MEASURE_TYPES),
                    ("category", "1"),
                    ("startdate", &*start),
                    ("enddate", &*end),
                ];
                self.read_pages("v2/measure", "getmeas", &parameters, token).await
            }
            SLEEP_SUMMARY => {
                // Withings filters by the local date, which can be a day off from the UTC one.
                let first = (first - TimeDelta::days(1)).to_string();
                let last = (last + TimeDelta::days(1)).to_string();
                let parameters = [
                    ("startdateymd", &*first),
                    ("enddateymd", &*last),
                    ("data_fields", SLEEP_SUMMARY_FIELDS),
                ];
                self.read_pages("v2/sleep", "getsummary", &parameters, token).await
            }
            SLEEP => self.read_sleep(first, last, token).await,
            other => Err(unknown(other)),
        }
    }

    fn normalize(&self, stream: &str, answer: &Answer) -> Result<Normalized, ProviderError> {
        let (first, last) = days(&answer.request)?;
        let invalid =
            |problem: String| ProviderError::invalid_answer(format!("Withings {stream}: {problem}"));
        let pages = answer.pages.iter().map(Page::json).collect::<Result<Vec<_>, _>>()?;
        let records = |field: &str| -> Result<Vec<&Value>, ProviderError> {
            let mut records = Vec::new();
            for page in &pages {
                match &page["body"][field] {
                    Value::Array(items) => records.extend(items),
                    // Withings has both of these for an empty list.
                    Value::Null => {}
                    Value::Object(fields) if fields.is_empty() => {}
                    _ => return Err(invalid(format!("{field} is not a list"))),
                }
            }
            Ok(records)
        };
        let reading = match stream {
            ACTIVITY => read::activity(&records("activities")?),
            MEASURES => read::measures(&records("measuregrps")?),
            SLEEP_SUMMARY => read::sleep_summaries(&records("series")?, &(first..=last)),
            SLEEP => read::sleep(&records("series")?),
            other => return Err(unknown(other)),
        };
        Normalized::by_day(first..=last, reading).map_err(invalid)
    }
}

fn unknown(stream: &str) -> ProviderError {
    ProviderError::new(ErrorKind::Rejected, format!("Withings has no {stream}"))
}

/// From the first second of a day to the last of another, or to now. Withings includes the second a range ends
/// with.
fn seconds(first: NaiveDate, last: NaiveDate) -> (String, String) {
    let end = (utc_day_start(last + TimeDelta::days(1)).timestamp() - 1).min(Utc::now().timestamp());
    (utc_day_start(first).timestamp().to_string(), end.to_string())
}

fn next_page(page: &str) -> serde_json::Result<Option<String>> {
    #[derive(Deserialize)]
    struct Page {
        body: Body,
    }
    #[derive(Deserialize)]
    struct Body {
        more: Option<Value>,
        offset: Option<Value>,
    }
    let Page { body: Body { more, offset } } = serde_json::from_str(page)?;
    let has_more = matches!(more, Some(Value::Bool(true))) || more.and_then(|more| more.as_i64()) == Some(1);
    match offset {
        _ if !has_more => Ok(None),
        Some(Value::String(offset)) => Ok(Some(offset)),
        Some(Value::Number(offset)) => Ok(Some(offset.to_string())),
        _ => Err(serde::de::Error::custom("there is more, and no offset")),
    }
}

#[derive(Deserialize)]
struct Outcome {
    status: i64,
    error: Option<String>,
}

/// Withings answers failures with HTTP 200 and says what happened in the body.
fn check(status: StatusCode, body: &str) -> Result<(), Refusal> {
    check_http_status(status)?;
    let outcome: Outcome = serde_json::from_str(body)
        .map_err(|_| Refusal { kind: ErrorKind::InvalidAnswer, detail: Some("no status".to_owned()) })?;
    let kind = match outcome.status {
        0 => return Ok(()),
        100..=102 | 200 | 401 => ErrorKind::Unauthorized,
        522 => ErrorKind::Unavailable,
        601 => ErrorKind::RateLimited,
        _ => ErrorKind::Rejected,
    };
    let detail = outcome.error.map(|error| format!(": {error}")).unwrap_or_default();
    Err(Refusal { kind, detail: Some(format!("status {}{detail}", outcome.status)) })
}

fn read_tokens(status: StatusCode, body: &str) -> Result<TokenAnswer, ErrorKind> {
    #[derive(Deserialize)]
    struct Envelope {
        body: TokenAnswer,
    }
    check_http_status(status).map_err(|refusal| refusal.kind)?;
    let outcome: Outcome = serde_json::from_str(body).map_err(|_| ErrorKind::InvalidAnswer)?;
    match outcome {
        Outcome { status: 0, .. } => serde_json::from_str::<Envelope>(body)
            .map(|answer| answer.body)
            .map_err(|_| ErrorKind::InvalidAnswer),
        // A dead refresh token comes as a general parameter error, and only the text tells.
        Outcome { error: Some(error), .. } if error.contains("refresh_token") => {
            Err(ErrorKind::CredentialsRefused)
        }
        Outcome { status: 401, .. } => Err(ErrorKind::CredentialsRefused),
        Outcome { status: 601, .. } => Err(ErrorKind::RateLimited),
        Outcome { status: 522, .. } => Err(ErrorKind::Unavailable),
        _ => Err(ErrorKind::Rejected),
    }
}
