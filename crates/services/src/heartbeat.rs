use aqt_storage::sources::{self, SourceStatus};
use aqt_storage::streams;
use reqwest::{Client, Url};
use sqlx::PgPool;
use tracing::warn;

/// Tells a monitor such as healthchecks.io after every scheduled sync whether everything works. The monitor
/// raises the alarm, also when nothing comes any more because the server is down.
pub struct Heartbeat {
    http: Client,
    url: Url,
}

/// A stream that failed this often in a row needs a look. One failure is usually over by the next run.
const FAILURES_THAT_MATTER: i32 = 3;

impl Heartbeat {
    pub fn new(http: Client, url: Url) -> Self {
        Self { http, url }
    }

    pub async fn send(&self, pool: &PgPool) -> Result<(), sqlx::Error> {
        let problems = problems(pool).await?;
        let mut url = self.url.clone();
        if !problems.is_empty() {
            url.set_path(&format!("{}/fail", url.path().trim_end_matches('/')));
        }
        // The body names providers and streams, and nothing about health or errors.
        let sent = self.http.post(url).body(problems.join("\n")).send().await;
        if let Err(cause) = sent.and_then(reqwest::Response::error_for_status) {
            warn!(error = %cause.without_url(), "heartbeat_failed");
        }
        Ok(())
    }
}

async fn problems(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    let mut problems = Vec::new();
    for source in sources::list(pool).await? {
        match source.status {
            SourceStatus::Disconnected => {}
            SourceStatus::NeedsReauth => {
                problems.push(format!("{} has to be connected again", source.provider));
            }
            SourceStatus::Connected if source.sync_enabled => {
                let streams = streams::of_source(pool, source.id).await?;
                let failing = streams.iter().filter(|stream| {
                    stream.enabled && stream.is_offered && stream.failures >= FAILURES_THAT_MATTER
                });
                problems.extend(failing.map(|stream| format!("{} {} fails", source.provider, stream.code)));
            }
            SourceStatus::Connected => {}
        }
    }
    Ok(problems)
}
