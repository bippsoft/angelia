//! Logs and spans through `tracing`, with OTLP export switched on by `otlp.endpoint`, per ADR 0014.
//!
//! The OpenTelemetry layer is installed whether or not export is on, so every
//! span has a trace context that [`crate::trace_context`] can carry across an
//! RPC even when this process exports nothing.

use std::io::IsTerminal as _;

use opentelemetry::trace::TracerProvider as _;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::trace::SdkTracerProvider;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;
use tracing_subscriber::{EnvFilter, Layer as _, fmt};
use url::Url;

use crate::config::{LogConfig, LogFormat};

/// The `service.name` resource attribute and the tracer name.
pub const SERVICE_NAME: &str = "angelia-coordinator";

#[derive(Debug, thiserror::Error)]
pub enum TelemetryError {
    #[error("`log.filter` is not a valid filter directive: {0}")]
    Filter(#[from] tracing_subscriber::filter::ParseError),

    #[error(
        "cannot build the OTLP exporter: {0}. On Linux it reads the system CA certificates, or the bundle `SSL_CERT_FILE` names"
    )]
    Exporter(String),

    #[error(
        "`otlp.endpoint` is set but this build has no OTLP exporter. Rebuild with the `otlp` feature"
    )]
    OtlpNotBuilt,

    #[error("cannot install the tracing subscriber: {0}")]
    Install(#[from] tracing_subscriber::util::TryInitError),
}

/// The installed telemetry pipeline. Call [`Telemetry::shutdown`] before exit to flush spans.
pub struct Telemetry {
    provider: SdkTracerProvider,
}

impl Telemetry {
    /// Installs the global subscriber with the fmt layer and the OpenTelemetry layer.
    pub fn init(log: &LogConfig, otlp_endpoint: Option<&Url>) -> Result<Self, TelemetryError> {
        let filter = EnvFilter::try_new(&log.filter)?;
        let provider = tracer_provider(otlp_endpoint)?;

        let fmt_layer = match log.format {
            LogFormat::Text => fmt::layer()
                .with_ansi(std::io::stderr().is_terminal())
                .with_writer(std::io::stderr)
                .boxed(),
            LogFormat::Json => fmt::layer().json().with_writer(std::io::stderr).boxed(),
        };
        let otel_layer = tracing_opentelemetry::layer().with_tracer(provider.tracer(SERVICE_NAME));

        tracing_subscriber::registry()
            .with(fmt_layer)
            .with(otel_layer)
            .with(filter)
            .try_init()?;

        Ok(Self { provider })
    }

    /// Flushes pending spans and stops the exporter.
    pub fn shutdown(self) {
        if let Err(error) = self.provider.shutdown() {
            tracing::warn!(%error, "cannot shut down the tracer provider");
        }
    }
}

/// Builds the tracer provider, with a batch OTLP exporter when an endpoint is given.
pub fn tracer_provider(otlp_endpoint: Option<&Url>) -> Result<SdkTracerProvider, TelemetryError> {
    let resource = Resource::builder().with_service_name(SERVICE_NAME).build();
    let builder = SdkTracerProvider::builder().with_resource(resource);
    let builder = match otlp_endpoint {
        None => builder,
        Some(endpoint) => with_otlp(builder, endpoint)?,
    };
    Ok(builder.build())
}

/// The OTLP/HTTP traces URL for a collector base URL, `<endpoint>/v1/traces`.
pub fn traces_url(endpoint: &Url) -> String {
    format!("{}/v1/traces", endpoint.as_str().trim_end_matches('/'))
}

#[cfg(feature = "otlp")]
fn with_otlp(
    builder: opentelemetry_sdk::trace::TracerProviderBuilder,
    endpoint: &Url,
) -> Result<opentelemetry_sdk::trace::TracerProviderBuilder, TelemetryError> {
    use opentelemetry_otlp::{SpanExporter, WithExportConfig as _};

    let exporter = SpanExporter::builder()
        .with_http()
        .with_endpoint(traces_url(endpoint))
        .build()
        .map_err(|error| TelemetryError::Exporter(error.to_string()))?;
    Ok(builder.with_batch_exporter(exporter))
}

#[cfg(not(feature = "otlp"))]
fn with_otlp(
    _builder: opentelemetry_sdk::trace::TracerProviderBuilder,
    _endpoint: &Url,
) -> Result<opentelemetry_sdk::trace::TracerProviderBuilder, TelemetryError> {
    Err(TelemetryError::OtlpNotBuilt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traces_url_appends_the_signal_path() {
        let with_slash = Url::parse("http://collector:4318/").unwrap();
        let with_prefix = Url::parse("http://collector:4318/otlp").unwrap();

        assert_eq!(traces_url(&with_slash), "http://collector:4318/v1/traces");
        assert_eq!(
            traces_url(&with_prefix),
            "http://collector:4318/otlp/v1/traces"
        );
    }

    #[test]
    fn provider_builds_without_an_endpoint() {
        let provider = tracer_provider(None).unwrap();
        provider.shutdown().unwrap();
    }

    #[cfg(feature = "otlp")]
    #[test]
    fn provider_builds_with_an_endpoint() {
        let endpoint = Url::parse("http://127.0.0.1:4318").unwrap();
        let provider = tracer_provider(Some(&endpoint)).unwrap();
        drop(provider);
    }

    #[test]
    fn invalid_filter_is_rejected() {
        let log = LogConfig {
            filter: "info,[".to_owned(),
            format: LogFormat::Text,
        };
        assert!(matches!(
            Telemetry::init(&log, None),
            Err(TelemetryError::Filter(_))
        ));
    }
}
