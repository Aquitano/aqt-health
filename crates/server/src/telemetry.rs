use std::env;
use std::io::{IsTerminal, stdout};

use opentelemetry::global;
use opentelemetry_appender_tracing::layer::{OpenTelemetryTracingBridge, TracingSpanAttributes};
use opentelemetry_otlp::{LogExporter, MetricExporter};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::logs::SdkLoggerProvider;
use opentelemetry_sdk::metrics::SdkMeterProvider;
use tracing::level_filters::LevelFilter;
use tracing::{info, warn};
use tracing_subscriber::filter::{Targets, filter_fn};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{Layer, fmt};

use crate::config::Config;

/// The exporters that still hold data when the process ends.
pub struct Telemetry(Option<(SdkLoggerProvider, SdkMeterProvider)>);

/// Starts logging to stdout. Once `OTEL_EXPORTER_OTLP_ENDPOINT` is set, logs and metrics also go there.
pub fn start(config: &Config) -> anyhow::Result<Telemetry> {
    let exporters = match env::var("OTEL_EXPORTER_OTLP_ENDPOINT") {
        Ok(endpoint) if !endpoint.trim().is_empty() => Some(exporters()?),
        _ => None,
    };
    let filter =
        Targets::new().with_default(LevelFilter::INFO).with_target("sqlx::query", config.sql_log_level);
    let lines = fmt::layer().with_ansi(stdout().is_terminal());
    let lines = if config.json_logs {
        lines.json().flatten_event(true).with_span_list(false).boxed()
    } else {
        lines.boxed()
    };
    let export = exporters.as_ref().map(|(logs, _)| {
        OpenTelemetryTracingBridge::builder(logs)
            .with_tracing_span_attributes(TracingSpanAttributes::all())
            .build()
            // A failed export must not queue its own error for the next one.
            .with_filter(filter_fn(|event| !event.target().starts_with("opentelemetry")))
    });
    tracing_subscriber::registry().with(filter).with(lines).with(export).init();
    if exporters.is_none() {
        info!("OTLP export is off because OTEL_EXPORTER_OTLP_ENDPOINT is not set");
    }
    Ok(Telemetry(exporters))
}

fn exporters() -> anyhow::Result<(SdkLoggerProvider, SdkMeterProvider)> {
    let name = env::var("OTEL_SERVICE_NAME").ok().filter(|name| !name.trim().is_empty());
    let resource =
        Resource::builder().with_service_name(name.unwrap_or_else(|| "aqt-health".to_owned())).build();
    let logs = SdkLoggerProvider::builder()
        .with_batch_exporter(LogExporter::builder().with_http().build()?)
        .with_resource(resource.clone())
        .build();
    let metrics = SdkMeterProvider::builder()
        .with_periodic_exporter(MetricExporter::builder().with_http().build()?)
        .with_resource(resource)
        .build();
    global::set_meter_provider(metrics.clone());
    Ok((logs, metrics))
}

impl Telemetry {
    /// Sends what is still queued.
    pub fn flush(self) {
        let Some((logs, metrics)) = self.0 else { return };
        for result in [logs.shutdown(), metrics.shutdown()] {
            if let Err(cause) = result {
                warn!(error = %cause, "telemetry_flush_failed");
            }
        }
    }
}
