use std::sync::Arc;

use aqt_core::time::{Clock, Zone, parse_instant};
use aqt_providers::{OAuthSettings, Provider, Withings};
use aqt_services::sources::Callback;
use aqt_services::{App, Error, Settings};
use serde_json::{Value, json};
use sqlx::PgPool;
use wiremock::matchers::{body_string_contains, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::support::NOW;

/// The application with a Withings that answers `tokens` and has no data.
async fn start(pool: PgPool, withings: &MockServer) -> App {
    Mock::given(path("/v2/measure"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"status": 0, "body": {}})))
        .mount(withings)
        .await;
    Mock::given(path("/v2/sleep"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"status": 0, "body": {}})))
        .mount(withings)
        .await;
    let settings = OAuthSettings {
        client_id: "id".to_owned(),
        client_secret: "secret".to_owned(),
        redirect_uri: "https://health.test/callback".to_owned(),
        token_url: format!("{}/token", withings.uri()),
        authorization_url: "https://withings.test/authorize".to_owned(),
    };
    let http = reqwest::Client::new();
    let provider: Arc<dyn Provider> = Arc::new(Withings::new(http.clone(), &withings.uri(), settings));
    let clock = Clock::fixed(parse_instant(NOW).unwrap());
    let app = App::new(
        pool,
        clock,
        http,
        vec![provider],
        Settings { zone: Zone::UTC, encryption_key: "secret".to_owned(), heartbeat_url: None },
    );
    app.start().await.unwrap();
    app
}

async fn answer_tokens(withings: &MockServer, grant: &str, answer: &Value) {
    Mock::given(path("/token"))
        .and(body_string_contains(grant))
        .respond_with(ResponseTemplate::new(200).set_body_json(answer))
        .mount(withings)
        .await;
}

async fn connect(app: &App) -> Result<i16, Error> {
    let started = app.sources.connect("withings").await?;
    let state = started.authorization_url.split("state=").nth(1).map(str::to_owned);
    let callback = Callback { code: Some("code".to_owned()), state, error: None };
    Ok(app.sources.complete("withings", callback).await?.source_id)
}

async fn source(pool: &PgPool) -> (String, Option<String>) {
    sqlx::query_as("SELECT status, credentials FROM sources").fetch_one(pool).await.unwrap()
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn a_state_works_once_and_tokens_are_stored_encrypted(pool: PgPool) {
    let withings = MockServer::start().await;
    let tokens =
        json!({"userid": 7, "access_token": "first-a", "refresh_token": "first-r", "expires_in": 10_800});
    answer_tokens(&withings, "authorization_code", &json!({"status": 0, "body": tokens})).await;
    let app = start(pool.clone(), &withings).await;
    connect(&app).await.unwrap();
    let (status, credentials) = source(&pool).await;
    assert_eq!(status, "connected");
    assert!(!credentials.unwrap().contains("first"));

    let callback = || Callback { code: Some("code".into()), state: Some("guessed".into()), error: None };
    assert!(matches!(app.sources.complete("withings", callback()).await, Err(Error::Validation(_))));
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn a_replaced_refresh_token_is_kept_and_a_dead_one_waits_for_the_user(pool: PgPool) {
    let withings = MockServer::start().await;
    let tokens = |name: &str| {
        json!({"status": 0, "body": {"userid": 7, "access_token": format!("{name}-a"),
               "refresh_token": format!("{name}-r"), "expires_in": 0}})
    };
    answer_tokens(&withings, "authorization_code", &tokens("first")).await;
    answer_tokens(&withings, "refresh_token=first-r", &tokens("second")).await;
    answer_tokens(
        &withings,
        "refresh_token=second-r",
        &json!({"status": 503, "body": {}, "error": "Invalid Params: invalid refresh_token"}),
    )
    .await;
    let app = start(pool.clone(), &withings).await;
    let id = connect(&app).await.unwrap();
    let limit = std::time::Duration::from_secs(20);
    let idle = app.workload.wait_until_idle(std::time::Duration::from_millis(40));
    tokio::time::timeout(limit, idle).await.unwrap();
    assert_eq!(source(&pool).await.0, "needs_reauth");

    app.sources.disconnect(id).await.unwrap();
    assert_eq!(source(&pool).await, ("disconnected".to_owned(), None));
}
