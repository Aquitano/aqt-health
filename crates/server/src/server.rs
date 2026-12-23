use std::future::IntoFuture;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use aqt_api::ApiSettings;
use aqt_core::time::Clock;
use aqt_providers::{Demo, Google, Hevy, Provider, Withings, http_client};
use aqt_services::{App, Settings, keys};
use axum::serve::ListenerExt;
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use crate::config::Config;

/// Runs the server until a signal or the idle limit stops it.
pub async fn serve(config: Config) -> anyhow::Result<()> {
    // In its container the server is process 1, which only stops for a signal that it handles. So the
    // handlers come first, and a migration can be interrupted.
    let mut signals = StopSignals::listen()?;
    let idle_exit_after = config.idle_exit_after;
    let server = tokio::select! {
        started = Server::start(config) => started?,
        signal = signals.next() => {
            info!(signal, "start_cancelled");
            return Ok(());
        }
    };
    tokio::select! {
        signal = signals.next() => info!(signal, "server_stopping"),
        () = idle(&server.app, idle_exit_after) => info!(after = ?idle_exit_after, "idle_exit"),
    }
    const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);
    match tokio::time::timeout(SHUTDOWN_TIMEOUT, server.shut_down()).await {
        Ok(finished) => finished,
        Err(_) => {
            warn!("shutdown_timed_out");
            Ok(())
        }
    }
}

struct Server {
    app: Arc<App>,
    pool: PgPool,
    http: JoinHandle<io::Result<()>>,
    stop_http: CancellationToken,
}

impl Server {
    async fn start(config: Config) -> anyhow::Result<Self> {
        // Clients that connect during the start wait in the backlog.
        let listener =
            TcpListener::bind((Ipv4Addr::UNSPECIFIED, config.port)).await.context("cannot open the port")?;
        let pool = aqt_storage::connect(&config.database).await.with_context(|| {
            let target = &config.database.connection;
            format!("cannot connect to PostgreSQL at {}:{}", target.get_host(), target.get_port())
        })?;
        aqt_storage::migrate(&pool).await.context("cannot migrate the database")?;
        let http = http_client()?;
        let mut providers: Vec<Arc<dyn Provider>> = vec![
            Arc::new(Google::new(http.clone(), &config.google.api_url, config.google.oauth)),
            Arc::new(Withings::new(http.clone(), &config.withings.api_url, config.withings.oauth)),
            Arc::new(Hevy::new(http.clone(), &config.hevy_url, config.hevy_key)),
        ];
        if config.has_demo {
            providers.push(Arc::new(Demo));
        }
        let settings = Settings {
            zone: config.zone,
            encryption_key: config.encryption_key,
            heartbeat_url: config.heartbeat_url,
        };
        let app = Arc::new(App::new(pool.clone(), Clock::system(), http, providers, settings));
        keys::configure(&app, &config.owner_key).await?;
        app.start().await?;

        let settings =
            ApiSettings { max_body_bytes: config.max_body_bytes, public_docs: !config.is_production };
        let router = aqt_api::router(Arc::clone(&app), settings);
        let listener = listener.tap_io(|connection| {
            if let Err(cause) = connection.set_nodelay(true) {
                warn!(error = %cause, "tcp_nodelay_failed");
            }
        });
        let stop_http = CancellationToken::new();
        let http = axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
            .with_graceful_shutdown(stop_http.clone().cancelled_owned());
        info!(port = config.port, "server_started");
        Ok(Self { app, pool, http: tokio::spawn(http.into_future()), stop_http })
    }

    /// Stops the background jobs and answers the open requests.
    async fn shut_down(self) -> anyhow::Result<()> {
        self.stop_http.cancel();
        self.app.workload.cancel_jobs();
        self.http.await??;
        self.app.workload.finish().await;
        self.pool.close().await;
        Ok(())
    }
}

struct StopSignals {
    terminate: Signal,
    interrupt: Signal,
}

impl StopSignals {
    fn listen() -> io::Result<Self> {
        Ok(Self { terminate: signal(SignalKind::terminate())?, interrupt: signal(SignalKind::interrupt())? })
    }

    async fn next(&mut self) -> &'static str {
        tokio::select! {
            _ = self.terminate.recv() => "SIGTERM",
            _ = self.interrupt.recv() => "SIGINT",
        }
    }
}

async fn idle(app: &App, after: Option<Duration>) {
    match after {
        Some(after) => app.workload.wait_until_idle(after).await,
        None => std::future::pending().await,
    }
}
