use aqt_providers::Fetched;
use aqt_services::Error;
use aqt_services::connections::{Callback, Connected};
use chrono::TimeDelta;
use sqlx::PgPool;

use crate::support::{FAKE, FakeProvider, Fixture};

async fn callback(fixture: &Fixture, state: &str) -> Result<Connected, Error> {
    let callback = Callback { code: Some("code".into()), state: Some(state.into()), error: None };
    fixture.app.connections.complete(FAKE.code, callback).await
}

#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn an_oauth_state_works_once_soon_and_for_its_provider(pool: PgPool) {
    let (provider, _) = FakeProvider::new(|_, _| Ok(Fetched::default()));
    let fixture = Fixture::with_providers(pool, vec![Box::new(provider)]).await;
    let new_state = async || {
        // The fake provider's authorization URL is the state.
        fixture.app.connections.start(FAKE.code).await.expect("started").authorization_url
    };
    let refused = async |state: &str, reason: &str| match callback(&fixture, state).await {
        Err(Error::Validation(issues)) => assert_eq!(issues[0].message, reason),
        other => panic!("{other:?}"),
    };

    let used = new_state().await;
    callback(&fixture, &used).await.expect("connected");
    refused(&used, "was already used").await;

    let foreign = new_state().await;
    fixture
        .execute("UPDATE provider_oauth_states SET provider_code = 'withings' WHERE consumed_at IS NULL")
        .await;
    refused(&foreign, "is invalid").await;

    let late = new_state().await;
    fixture.advance(TimeDelta::minutes(11));
    refused(&late, "has expired").await;
}
