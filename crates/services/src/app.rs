use std::sync::Arc;
use std::time::Duration;

use aqt_core::time::{Clock, Zone};
use aqt_providers::Provider;
use reqwest::Url;
use sqlx::PgPool;

use crate::heartbeat::Heartbeat;
use crate::sources::Sources;
use crate::syncs::Syncs;
use crate::token_cipher::TokenCipher;
use crate::{Providers, Workload, maintenance};

pub struct Settings {
    /// Decides where days start for a request that names no time zone.
    pub zone: Zone,
    /// Encrypts the tokens of connected accounts.
    pub encryption_key: String,
    /// Where to report after every scheduled sync whether everything works.
    pub heartbeat_url: Option<Url>,
}

/// The running application, shared by every request and background job.
pub struct App {
    pub pool: PgPool,
    pub clock: Clock,
    pub zone: Zone,
    pub workload: Workload,
    pub providers: Providers,
    pub sources: Sources,
    pub syncs: Syncs,
}

impl App {
    pub fn new(
        pool: PgPool,
        clock: Clock,
        http: reqwest::Client,
        providers: Vec<Arc<dyn Provider>>,
        settings: Settings,
    ) -> Self {
        let workload = Workload::default();
        let providers = Providers::new(providers);
        let cipher = Arc::new(TokenCipher::new(&settings.encryption_key));
        let heartbeat = settings.heartbeat_url.map(|url| Heartbeat::new(http, url));
        let syncs = Syncs::new(
            pool.clone(),
            clock.clone(),
            workload.clone(),
            providers.clone(),
            Arc::clone(&cipher),
            heartbeat,
        );
        Self {
            sources: Sources::new(pool.clone(), clock.clone(), providers.clone(), cipher, syncs.clone()),
            syncs,
            pool,
            clock,
            zone: settings.zone,
            workload,
            providers,
        }
    }

    /// Adds what the configuration and this version bring, and starts the background jobs. One of them picks
    /// up the syncs that the last process did not finish.
    pub async fn start(&self) -> Result<(), sqlx::Error> {
        const TICK: Duration = Duration::from_secs(60);
        const DAY: Duration = Duration::from_secs(24 * 60 * 60);
        self.sources.update().await?;
        let (pool, providers) = (self.pool.clone(), self.providers.clone());
        self.workload.spawn(async move { maintenance::catch_up(&pool, &providers).await });
        let (pool, clock) = (self.pool.clone(), self.clock.clone());
        self.workload.repeat(DAY, move || {
            let (pool, clock) = (pool.clone(), clock.clone());
            async move { maintenance::prune(&pool, &clock).await }
        });
        let syncs = self.syncs.clone();
        self.workload.repeat(TICK, move || {
            let syncs = syncs.clone();
            async move { syncs.dispatch().await }
        });
        Ok(())
    }
}
