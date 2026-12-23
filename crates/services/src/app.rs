use std::time::Duration;

use aqt_core::time::Clock;
use aqt_providers::Provider;
use sqlx::PgPool;

use crate::connections::Connections;
use crate::provider_reports::ProviderReports;
use crate::replay::Replays;
use crate::schedules::Schedules;
use crate::sync::SyncEngine;
use crate::sync_jobs::SyncJobs;
use crate::{Providers, Workload, rebuilds};

/// The running application, shared by every request and background tick.
pub struct App {
    pub pool: PgPool,
    pub clock: Clock,
    pub workload: Workload,
    pub providers: Providers,
    pub provider_reports: ProviderReports,
    pub connections: Connections,
    pub sync_jobs: SyncJobs,
    pub schedules: Schedules,
    pub replays: Replays,
}

impl App {
    pub fn new(pool: PgPool, clock: Clock, clients: Vec<Box<dyn Provider>>) -> Self {
        let workload = Workload::default();
        let providers = Providers::new(clients);
        let engine = SyncEngine::new(pool.clone(), clock.clone(), workload.clone());
        Self {
            provider_reports: ProviderReports::new(pool.clone(), clock.clone(), providers.clone()),
            connections: Connections::new(pool.clone(), clock.clone(), providers.clone()),
            sync_jobs: SyncJobs::new(
                pool.clone(),
                clock.clone(),
                workload.clone(),
                providers.clone(),
                engine.clone(),
            ),
            schedules: Schedules::new(
                pool.clone(),
                clock.clone(),
                workload.clone(),
                providers.clone(),
                engine,
            ),
            replays: Replays::new(pool.clone(), clock.clone(), workload.clone()),
            pool,
            clock,
            workload,
            providers,
        }
    }

    /// Settles what the last process left unfinished and starts the periodic work.
    pub async fn start(&self) -> Result<(), sqlx::Error> {
        const TICK: Duration = Duration::from_secs(60);
        self.replays.fail_interrupted().await?;
        self.sync_jobs.resume_interrupted().await?;

        let schedules = self.schedules.clone();
        self.workload.repeat(TICK, move || {
            let schedules = schedules.clone();
            async move { schedules.run_due().await }
        });
        let (pool, clock) = (self.pool.clone(), self.clock.clone());
        self.workload.repeat(TICK, move || {
            let (pool, clock) = (pool.clone(), clock.clone());
            async move { rebuilds::sweep(&pool, &clock).await }
        });
        Ok(())
    }
}
