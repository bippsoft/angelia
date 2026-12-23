//! W3C `traceparent` strings for carrying trace context in RPC envelopes, per ADR 0014.
//!
//! The envelope from #16 stays a plain string field, so this module does not
//! depend on its type. A sender calls [`inject`] on the span that covers the
//! request and stores the string. A receiver creates its span, then calls
//! [`extract`] with the string before entering the span, so the span continues
//! the sender's trace.

use opentelemetry::Context;
use opentelemetry::propagation::{Extractor, Injector, TextMapPropagator as _};
use opentelemetry::trace::TraceContextExt as _;
use opentelemetry_sdk::propagation::TraceContextPropagator;
use tracing::Span;
use tracing_opentelemetry::{OpenTelemetrySpanExt as _, SetParentError};

/// The W3C Trace Context header name, used as the carrier key.
pub const TRACEPARENT: &str = "traceparent";

#[derive(Debug, thiserror::Error)]
pub enum TraceContextError {
    #[error("`{0}` is not a valid W3C traceparent")]
    Invalid(String),

    #[error("cannot continue the trace on this span: {0}")]
    SetParent(#[from] SetParentError),
}

/// Returns the `traceparent` of `span`, or `None` when the span has no valid trace context,
/// such as when no OpenTelemetry layer is installed.
pub fn inject(span: &Span) -> Option<String> {
    to_traceparent(&span.context())
}

/// Returns the `traceparent` of the current span.
pub fn inject_current() -> Option<String> {
    inject(&Span::current())
}

/// Makes `span` continue the trace named by `traceparent`. Call it before the span is entered.
pub fn extract(span: &Span, traceparent: &str) -> Result<(), TraceContextError> {
    span.set_parent(from_traceparent(traceparent)?)?;
    Ok(())
}

/// Formats the span context of an OpenTelemetry context as a `traceparent`.
pub fn to_traceparent(cx: &Context) -> Option<String> {
    let mut carrier = Carrier::default();
    TraceContextPropagator::new().inject_context(cx, &mut carrier);
    carrier.traceparent
}

/// Parses a `traceparent` into an OpenTelemetry context holding a remote span context.
pub fn from_traceparent(traceparent: &str) -> Result<Context, TraceContextError> {
    let carrier = Carrier {
        traceparent: Some(traceparent.to_owned()),
    };
    let cx = TraceContextPropagator::new().extract(&carrier);
    if cx.span().span_context().is_valid() {
        Ok(cx)
    } else {
        Err(TraceContextError::Invalid(traceparent.to_owned()))
    }
}

/// A carrier holding only `traceparent`. `tracestate` is not carried.
#[derive(Default)]
struct Carrier {
    traceparent: Option<String>,
}

impl Injector for Carrier {
    fn set(&mut self, key: &str, value: String) {
        if key == TRACEPARENT {
            self.traceparent = Some(value);
        }
    }
}

impl Extractor for Carrier {
    fn get(&self, key: &str) -> Option<&str> {
        (key == TRACEPARENT)
            .then_some(self.traceparent.as_deref())
            .flatten()
    }

    fn keys(&self) -> Vec<&str> {
        match self.traceparent {
            Some(_) => vec![TRACEPARENT],
            None => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use opentelemetry::trace::TracerProvider as _;
    use opentelemetry_sdk::trace::SdkTracerProvider;
    use tracing_subscriber::layer::SubscriberExt as _;

    use super::*;

    const SAMPLED: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
    const UNSAMPLED: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-00";

    fn with_otel<R>(f: impl FnOnce() -> R) -> R {
        let provider = SdkTracerProvider::builder().build();
        let subscriber = tracing_subscriber::registry()
            .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("test")));
        tracing::subscriber::with_default(subscriber, f)
    }

    fn trace_id(traceparent: &str) -> &str {
        traceparent.split('-').nth(1).unwrap()
    }

    fn span_id(traceparent: &str) -> &str {
        traceparent.split('-').nth(2).unwrap()
    }

    #[test]
    fn string_round_trips_through_a_context() {
        for traceparent in [SAMPLED, UNSAMPLED] {
            let cx = from_traceparent(traceparent).unwrap();
            assert_eq!(to_traceparent(&cx).as_deref(), Some(traceparent));
        }
    }

    #[test]
    fn invalid_strings_are_rejected() {
        for invalid in [
            "",
            "garbage",
            "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01",
            "ff-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7",
        ] {
            assert!(
                matches!(
                    from_traceparent(invalid),
                    Err(TraceContextError::Invalid(_))
                ),
                "{invalid:?} was accepted"
            );
        }
    }

    #[test]
    fn a_span_continues_the_trace_it_extracts() {
        with_otel(|| {
            let sender = tracing::info_span!("sender");
            let sent = inject(&sender).expect("the sender span has a trace context");

            let receiver = tracing::info_span!("receiver");
            extract(&receiver, &sent).unwrap();
            let received = inject(&receiver).expect("the receiver span has a trace context");

            assert_eq!(trace_id(&received), trace_id(&sent));
            assert_ne!(span_id(&received), span_id(&sent));
        });
    }

    #[test]
    fn a_span_continues_a_remote_trace() {
        with_otel(|| {
            let receiver = tracing::info_span!("receiver");
            extract(&receiver, SAMPLED).unwrap();
            let _entered = receiver.enter();

            let current = inject_current().unwrap();
            assert_eq!(trace_id(&current), trace_id(SAMPLED));
            assert_ne!(span_id(&current), span_id(SAMPLED));
        });
    }

    #[test]
    fn without_the_layer_there_is_nothing_to_carry() {
        let span = tracing::info_span!("untraced");
        assert_eq!(inject(&span), None);
        assert!(extract(&span, SAMPLED).is_err());
    }
}
