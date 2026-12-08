// SPDX-License-Identifier: Apache-2.0

//! OTLP logger provider for emitting policy findings as log records.

use opentelemetry::logs::{AnyValue, LogRecord as _, Logger, LoggerProvider, Severity};
use opentelemetry::{Key, KeyValue, SpanId, TraceId};
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::logs::SdkLoggerProvider;
use opentelemetry_sdk::resource::ResourceDetector;
use opentelemetry_sdk::Resource;
use serde_json::Value as JsonValue;
use weaver_checker::{FindingLevel, PolicyFinding};

use crate::generated::attributes::{FindingId, FindingLevel as GeneratedFindingLevel, SignalType};
use crate::generated::entities::{
    ServiceCriticality, SERVICE_CRITICALITY, SERVICE_NAME, SERVICE_VERSION,
};
use crate::generated::events;
use crate::sample_attribute::SampleAttribute;
use crate::{Error, Sample, SampleRef};

/// Type alias for log attributes as (Key, AnyValue) pairs
type LogAttribute = (Key, AnyValue);

/// Custom resource detector that provides weaver-specific defaults
struct WeaverResourceDetector;

impl ResourceDetector for WeaverResourceDetector {
    fn detect(&self) -> Resource {
        let user_set_service_name = std::env::var("OTEL_SERVICE_NAME").is_ok()
            || std::env::var("OTEL_RESOURCE_ATTRIBUTES")
                .map(|attrs| {
                    attrs
                        .split(',')
                        .any(|kv| kv.split_once('=').is_some_and(|(k, _)| k == SERVICE_NAME))
                })
                .unwrap_or(false);

        // Build the base service with optional fields that always apply.
        let mut attrs = Vec::new();
        if !user_set_service_name {
            attrs.push(KeyValue::new(SERVICE_NAME, "weaver"));
        }
        attrs.push(KeyValue::new(
            SERVICE_CRITICALITY,
            ServiceCriticality::Low.to_string(),
        ));
        attrs.push(KeyValue::new(SERVICE_VERSION, env!("CARGO_PKG_VERSION")));

        Resource::builder_empty().with_attributes(attrs).build()
    }
}

/// Build a Resource with environment variable detection and fallback defaults
fn build_resource() -> Resource {
    Resource::builder()
        .with_detector(Box::new(WeaverResourceDetector))
        .build()
}

/// OTLP emitter for policy findings
pub struct OtlpEmitter {
    provider: SdkLoggerProvider,
}

impl OtlpEmitter {
    /// Create a new OTLP emitter with gRPC export
    ///
    /// NOTE: This must be called from within an active Tokio runtime context
    /// because the batch exporter spawns background tasks.
    pub fn new_grpc(endpoint: &str) -> Result<Self, Error> {
        let exporter = opentelemetry_otlp::LogExporter::builder()
            .with_tonic()
            .with_endpoint(endpoint)
            .build()
            .map_err(|e| Error::OutputError {
                error: format!("Failed to create OTLP log exporter: {e}"),
            })?;

        let provider = SdkLoggerProvider::builder()
            .with_resource(build_resource())
            .with_batch_exporter(exporter)
            .build();

        Ok(OtlpEmitter { provider })
    }

    /// Create a new OTLP emitter with stdout export (for debugging)
    #[must_use]
    pub fn new_stdout() -> Self {
        let exporter = opentelemetry_stdout::LogExporter::default();

        let provider = SdkLoggerProvider::builder()
            .with_resource(build_resource())
            .with_simple_exporter(exporter)
            .build();

        OtlpEmitter { provider }
    }

    /// Emit a policy finding as an OTLP log record
    pub fn emit_finding(
        &self,
        finding: &PolicyFinding,
        sample_ref: &SampleRef<'_>,
        parent_signal: &Sample,
    ) {
        log::debug!("Emitting finding: {} - {}", finding.id, finding.message);
        let logger = self.provider.logger("weaver.live_check");
        let mut log_record = logger.create_log_record();

        let finding_id = FindingId::from(finding.id.clone());
        let level = GeneratedFindingLevel::from(&finding.level);
        let signal_type: Option<SignalType> =
            finding.signal_type.as_deref().and_then(|s| s.parse().ok());
        let context_attrs = finding
            .context
            .as_ref()
            .map(flatten_finding_context)
            .unwrap_or_default();
        let resource_attrs = parent_signal
            .resource()
            .map(|r| flatten_resource_attributes(&r.attributes))
            .unwrap_or_default();

        events::populate_finding_log_record(
            &mut log_record,
            finding.message.clone(),
            finding_level_to_severity(&finding.level),
            &context_attrs,
            &finding_id,
            &level,
            &resource_attrs,
            &sample_ref.sample_type(),
            finding.signal_name.as_deref(),
            signal_type.as_ref(),
        );

        if let Some((trace_id, span_id)) = trace_context_from_sample(parent_signal) {
            log_record.set_trace_context(trace_id, span_id, None);
        }

        logger.emit(log_record);
    }

    /// Force-flush any pending log records without shutting down the provider.
    pub fn force_flush(&self) -> Result<(), Error> {
        self.provider.force_flush().map_err(|e| Error::OutputError {
            error: format!("Failed to flush OTLP log provider: {e}"),
        })
    }

    /// Shutdown the provider, flushing any pending log records
    pub fn shutdown(&self) -> Result<(), Error> {
        self.provider.shutdown().map_err(|e| Error::OutputError {
            error: format!("Failed to shutdown OTLP log provider: {e}"),
        })
    }
}

fn trace_context_from_sample(sample: &Sample) -> Option<(TraceId, SpanId)> {
    let (trace_id, span_id) = sample.trace_context_ids()?;
    TraceId::from_hex(trace_id)
        .ok()
        .zip(SpanId::from_hex(span_id).ok())
}

impl From<&FindingLevel> for GeneratedFindingLevel {
    fn from(level: &FindingLevel) -> Self {
        match level {
            FindingLevel::Violation => Self::Violation,
            FindingLevel::Improvement => Self::Improvement,
            FindingLevel::Information => Self::Information,
        }
    }
}

/// Convert FindingLevel to OpenTelemetry Severity
fn finding_level_to_severity(level: &FindingLevel) -> Severity {
    match level {
        FindingLevel::Violation => Severity::Error,
        FindingLevel::Improvement => Severity::Warn,
        FindingLevel::Information => Severity::Info,
    }
}

/// Flatten resource attributes into suffix key-value pairs.
///
/// Keys are the raw attribute names (e.g. `service.name`); the generated
/// `populate_*_log_record` function prefixes them with the template constant.
fn flatten_resource_attributes(attributes: &[SampleAttribute]) -> Vec<LogAttribute> {
    attributes
        .iter()
        .filter_map(|attr| {
            attr.value
                .as_ref()
                .and_then(json_value_to_any_value)
                .map(|v| (Key::from(attr.name.clone()), v))
        })
        .collect()
}

/// Flatten finding context JSON into suffix key-value pairs with dot notation.
///
/// Keys are the flattened suffixes (e.g. `attribute_name`, `nested.value`);
/// the generated `populate_*_log_record` function prefixes them with the
/// template constant.
fn flatten_finding_context(context: &JsonValue) -> Vec<LogAttribute> {
    let mut attributes = Vec::new();
    flatten_json_recursive(context, "", &mut attributes);
    attributes
}

/// Convert a JSON value to an OpenTelemetry `AnyValue`, recursively for arrays and objects.
/// Returns `None` for null; null array elements and object entries are skipped since `AnyValue` has no null.
fn json_value_to_any_value(value: &JsonValue) -> Option<AnyValue> {
    match value {
        JsonValue::String(s) => Some(AnyValue::from(s.clone())),
        JsonValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(AnyValue::from(i))
            } else {
                n.as_f64().map(AnyValue::from)
            }
        }
        JsonValue::Bool(b) => Some(AnyValue::from(*b)),
        JsonValue::Array(arr) => Some(AnyValue::ListAny(Box::new(
            arr.iter().filter_map(json_value_to_any_value).collect(),
        ))),
        JsonValue::Object(map) => Some(AnyValue::Map(Box::new(
            map.iter()
                .filter_map(|(key, value)| {
                    json_value_to_any_value(value).map(|value| (Key::from(key.clone()), value))
                })
                .collect(),
        ))),
        JsonValue::Null => None,
    }
}

/// Recursively flatten JSON into key-value pairs with dot-separated suffixes.
fn flatten_json_recursive(value: &JsonValue, prefix: &str, attributes: &mut Vec<LogAttribute>) {
    match value {
        JsonValue::Object(map) => {
            for (key, val) in map {
                let new_prefix = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten_json_recursive(val, &new_prefix, attributes);
            }
        }
        JsonValue::Array(arr) => {
            for (idx, val) in arr.iter().enumerate() {
                let new_prefix = if prefix.is_empty() {
                    idx.to_string()
                } else {
                    format!("{prefix}.{idx}")
                };
                flatten_json_recursive(val, &new_prefix, attributes);
            }
        }
        _ => {
            // Skip scalar values at the root level (empty prefix) — they have
            // no key name to use as a suffix and would produce a malformed
            // attribute like "weaver.finding.context." with a trailing dot.
            if !prefix.is_empty() {
                if let Some(any_value) = json_value_to_any_value(value) {
                    attributes.push((Key::from(prefix.to_owned()), any_value));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample_metric::{SampleInstrument, SampleMetric};
    use crate::sample_resource::SampleResource;
    use crate::sample_span::{SampleSpan, SampleSpanEvent, SampleSpanLink, Status, StatusCode};
    use opentelemetry_sdk::logs::InMemoryLogExporter;
    use serde_json::json;
    use weaver_checker::{FindingLevel, PolicyFinding};
    use weaver_semconv::v1::group::{InstrumentSpec, SpanKindSpec};

    // Helper function to create a test attribute
    fn create_test_attribute(name: &str) -> SampleAttribute {
        SampleAttribute {
            name: name.to_owned(),
            value: None,
            r#type: None,
            live_check_result: None,
        }
    }

    // Helper function to create a test span
    fn create_test_span(name: &str) -> SampleSpan {
        SampleSpan {
            name: name.to_owned(),
            kind: SpanKindSpec::Internal,
            r#type: None,
            status: Some(Status {
                code: StatusCode::Ok,
                message: String::new(),
            }),
            attributes: vec![],
            span_events: vec![],
            span_links: vec![],
            instrumentation_scope: None,
            live_check_result: None,
            resource: None,
            trace_id: None,
            span_id: None,
            parent_span_id: None,
            trace_state: None,
            start_time: None,
            end_time: None,
        }
    }

    #[test]
    fn finding_trace_context_uses_the_source_span_ids() {
        let mut span = create_test_span("operation");
        span.trace_id = Some("00000000000000000000000000000001".to_owned());
        span.span_id = Some("0000000000000001".to_owned());

        let (trace_id, span_id) =
            trace_context_from_sample(&Sample::Span(span)).expect("trace context");
        assert_eq!(trace_id.to_string(), "00000000000000000000000000000001");
        assert_eq!(span_id.to_string(), "0000000000000001");
    }

    #[test]
    fn finding_trace_context_ignores_invalid_or_missing_ids() {
        let mut span = create_test_span("operation");
        span.trace_id = Some("not-a-trace-id".to_owned());
        span.span_id = Some("0000000000000001".to_owned());
        assert!(trace_context_from_sample(&Sample::Span(span)).is_none());

        assert!(
            trace_context_from_sample(&Sample::Attribute(create_test_attribute("key"))).is_none()
        );
    }

    #[test]
    fn emit_finding_sets_trace_context_from_parent_span() {
        let exporter = InMemoryLogExporter::default();
        let provider = SdkLoggerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .build();
        let emitter = OtlpEmitter { provider };
        let mut span = create_test_span("operation");
        span.trace_id = Some("00000000000000000000000000000001".to_owned());
        span.span_id = Some("0000000000000001".to_owned());
        let finding = create_test_finding(
            "test-finding",
            "test message",
            FindingLevel::Violation,
            Some("span"),
            Some("operation"),
            None,
        );

        let parent_signal = Sample::Span(span);
        let Sample::Span(parent_span) = &parent_signal else {
            unreachable!("parent signal is a span")
        };
        emitter.emit_finding(&finding, &SampleRef::Span(parent_span), &parent_signal);

        let emitted = exporter.get_emitted_logs().expect("emitted logs");
        assert_eq!(emitted.len(), 1);
        let trace_context = emitted[0]
            .record
            .trace_context()
            .expect("trace context on finding");
        assert_eq!(
            trace_context.trace_id.to_string(),
            "00000000000000000000000000000001"
        );
        assert_eq!(trace_context.span_id.to_string(), "0000000000000001");
    }

    // Helper function to create a test metric
    fn create_test_metric(name: &str) -> SampleMetric {
        SampleMetric {
            name: name.to_owned(),
            instrument: SampleInstrument::Supported(InstrumentSpec::Gauge),
            unit: "ms".to_owned(),
            data_points: None,
            instrumentation_scope: None,
            live_check_result: None,
            resource: None,
        }
    }

    // Helper function to create a test finding
    fn create_test_finding(
        id: &str,
        message: &str,
        level: FindingLevel,
        signal_type: Option<&str>,
        signal_name: Option<&str>,
        context: Option<serde_json::Value>,
    ) -> PolicyFinding {
        PolicyFinding {
            id: id.to_owned(),
            message: message.to_owned(),
            level,
            signal_type: signal_type.map(|s| s.to_owned()),
            signal_name: signal_name.map(|s| s.to_owned()),
            context,
        }
    }

    #[test]
    fn test_finding_level_to_severity() {
        assert_eq!(
            finding_level_to_severity(&FindingLevel::Violation),
            Severity::Error
        );
        assert_eq!(
            finding_level_to_severity(&FindingLevel::Improvement),
            Severity::Warn
        );
        assert_eq!(
            finding_level_to_severity(&FindingLevel::Information),
            Severity::Info
        );
    }

    #[test]
    fn test_flatten_json_simple_object() {
        let json = json!({
            "key1": "value1",
            "key2": 42,
            "key3": true
        });

        let attributes = flatten_finding_context(&json);

        assert_eq!(attributes.len(), 3);
        assert!(attributes.iter().any(|attr| attr.0.as_str() == "key1"));
        assert!(attributes.iter().any(|attr| attr.0.as_str() == "key2"));
        assert!(attributes.iter().any(|attr| attr.0.as_str() == "key3"));
    }

    #[test]
    fn test_flatten_json_nested_object() {
        let json = json!({
            "outer": {
                "inner": {
                    "value": "nested"
                }
            }
        });

        let attributes = flatten_finding_context(&json);

        assert_eq!(attributes.len(), 1);
        assert_eq!(attributes[0].0.as_str(), "outer.inner.value");
    }

    #[test]
    fn test_flatten_json_array() {
        let json = json!({
            "items": ["first", "second", "third"]
        });

        let attributes = flatten_finding_context(&json);

        assert_eq!(attributes.len(), 3);
        assert!(attributes.iter().any(|attr| attr.0.as_str() == "items.0"));
        assert!(attributes.iter().any(|attr| attr.0.as_str() == "items.1"));
        assert!(attributes.iter().any(|attr| attr.0.as_str() == "items.2"));
    }

    #[test]
    fn test_flatten_json_mixed_types() {
        let json = json!({
            "string": "text",
            "int": 123,
            "float": 45.67,
            "bool": false,
            "null": null
        });

        let attributes = flatten_finding_context(&json);

        // null should be skipped
        assert_eq!(attributes.len(), 4);
        assert!(attributes.iter().any(|attr| attr.0.as_str() == "string"));
        assert!(attributes.iter().any(|attr| attr.0.as_str() == "int"));
        assert!(attributes.iter().any(|attr| attr.0.as_str() == "float"));
        assert!(attributes.iter().any(|attr| attr.0.as_str() == "bool"));
    }

    #[test]
    fn test_flatten_json_empty_object() {
        let json = json!({});
        let attributes = flatten_finding_context(&json);
        assert_eq!(attributes.len(), 0);
    }

    #[test]
    fn test_flatten_json_scalar_root_is_dropped() {
        // A scalar value at the root has no key to use as a suffix, so it
        // should be silently dropped rather than producing an empty-key entry.
        assert!(flatten_finding_context(&json!("hello")).is_empty());
        assert!(flatten_finding_context(&json!(42)).is_empty());
        assert!(flatten_finding_context(&json!(true)).is_empty());
        assert!(flatten_finding_context(&json!(null)).is_empty());
    }

    #[test]
    fn test_custom_finding_id_round_trip() {
        use crate::FindingId;

        let custom_id = "my_custom_rego_policy";
        let parsed: FindingId = custom_id.parse().expect("should parse as Custom");
        assert_eq!(parsed, FindingId::Custom(custom_id.to_owned()));
        assert_eq!(parsed.to_string(), custom_id);

        // Known IDs should not fall into Custom
        let known: FindingId = "missing_attribute".parse().expect("should parse");
        assert_eq!(known, FindingId::MissingAttribute);
        assert_eq!(known.to_string(), "missing_attribute");
    }

    #[test]
    #[serial_test::serial(env)]
    fn test_resource_attributes_env_no_false_positive() {
        // A key like "my.service.name=foo" should NOT match SERVICE_NAME
        std::env::remove_var("OTEL_SERVICE_NAME");
        std::env::set_var(
            "OTEL_RESOURCE_ATTRIBUTES",
            "my.service.name=foo,deployment.environment=prod",
        );

        let detector = WeaverResourceDetector;
        let resource = detector.detect();
        let attrs: Vec<_> = resource.iter().collect();

        // service.name should be present (our default) because the env var
        // contains "my.service.name", not "service.name".
        let name_attr = attrs.iter().find(|(k, _)| k.as_str() == SERVICE_NAME);
        assert!(
            name_attr.is_some(),
            "service.name should be set because 'my.service.name' is not 'service.name'"
        );
        assert_eq!(
            name_attr.expect("checked above").1.as_str().as_ref(),
            "weaver"
        );

        // Clean up
        std::env::remove_var("OTEL_RESOURCE_ATTRIBUTES");
    }

    #[test]
    fn test_otlp_emitter_new_stdout() {
        let emitter = OtlpEmitter::new_stdout();
        assert!(emitter.shutdown().is_ok());
    }

    #[tokio::test]
    async fn test_otlp_emitter_new_grpc() {
        // Creates the emitter successfully but won't actually connect until we try to emit
        let emitter =
            OtlpEmitter::new_grpc("http://localhost:4317").expect("should create gRPC emitter");
        assert!(emitter.shutdown().is_ok());
    }

    #[tokio::test]
    async fn test_otlp_emitter_new_grpc_invalid_endpoint() {
        let result = OtlpEmitter::new_grpc("http:/invalid-endpoint:4317");
        assert!(matches!(result, Err(Error::OutputError { .. })));
    }

    #[test]
    fn test_emit_finding_with_stdout_emitter() {
        let emitter = OtlpEmitter::new_stdout();
        let sample = create_test_span("test.span");
        let parent_signal = Sample::Span(sample.clone());
        let sample_ref = SampleRef::Span(&sample);
        let finding = create_test_finding(
            "test_finding",
            "This is a test finding",
            FindingLevel::Violation,
            Some("span"),
            Some("test.span"),
            Some(json!({
                "attribute": "test.attr",
                "expected": "value"
            })),
        );

        emitter.emit_finding(&finding, &sample_ref, &parent_signal);

        assert!(emitter.shutdown().is_ok());
    }

    #[test]
    fn test_emit_finding_all_severity_levels() {
        let emitter = OtlpEmitter::new_stdout();
        let sample = create_test_attribute("test.attribute");
        let parent_signal = Sample::Attribute(sample.clone());
        let sample_ref = SampleRef::Attribute(&sample);

        for level in [
            FindingLevel::Violation,
            FindingLevel::Improvement,
            FindingLevel::Information,
        ] {
            let finding = create_test_finding(
                &format!("test_{:?}", level),
                &format!("Test {:?} message", level),
                level,
                None,
                None,
                None,
            );
            emitter.emit_finding(&finding, &sample_ref, &parent_signal);
        }

        assert!(emitter.shutdown().is_ok());
    }

    #[test]
    fn test_emit_finding_with_complex_context() {
        let emitter = OtlpEmitter::new_stdout();
        let sample = create_test_metric("test.metric");
        let parent_signal = Sample::Metric(sample.clone());
        let sample_ref = SampleRef::Metric(&sample);
        let finding = create_test_finding(
            "complex_context_test",
            "Testing complex context",
            FindingLevel::Improvement,
            Some("metric"),
            Some("test.metric"),
            Some(json!({
                "nested": {
                    "level1": {
                        "level2": "deep_value"
                    }
                },
                "array": [1, 2, 3],
                "mixed": {
                    "string": "text",
                    "number": 42,
                    "bool": true,
                    "null": null
                }
            })),
        );

        emitter.emit_finding(&finding, &sample_ref, &parent_signal);

        assert!(emitter.shutdown().is_ok());
    }

    #[test]
    fn test_json_value_to_any_value() {
        assert_eq!(
            json_value_to_any_value(&json!("hello")),
            Some(AnyValue::from("hello"))
        );
        assert_eq!(json_value_to_any_value(&json!(42)), Some(AnyValue::Int(42)));
        assert_eq!(
            json_value_to_any_value(&json!(45.67)),
            Some(AnyValue::Double(45.67))
        );
        assert_eq!(
            json_value_to_any_value(&json!(true)),
            Some(AnyValue::Boolean(true))
        );
        assert_eq!(json_value_to_any_value(&json!(null)), None);
        assert_eq!(
            json_value_to_any_value(&json!(["10.0.0.1", "192.168.1.1"])),
            Some(AnyValue::ListAny(Box::new(vec![
                AnyValue::from("10.0.0.1"),
                AnyValue::from("192.168.1.1"),
            ])))
        );
        assert_eq!(
            json_value_to_any_value(&json!([1, 2, 3])),
            Some(AnyValue::ListAny(Box::new(vec![
                AnyValue::Int(1),
                AnyValue::Int(2),
                AnyValue::Int(3),
            ])))
        );
        assert_eq!(
            json_value_to_any_value(&json!([])),
            Some(AnyValue::ListAny(Box::default()))
        );
        assert_eq!(
            json_value_to_any_value(&json!([null, "a", null])),
            Some(AnyValue::ListAny(Box::new(vec![AnyValue::from("a")])))
        );
    }

    fn map(entries: Vec<(&str, AnyValue)>) -> AnyValue {
        AnyValue::Map(Box::new(
            entries
                .into_iter()
                .map(|(key, value)| (Key::from(key.to_owned()), value))
                .collect(),
        ))
    }

    #[test]
    fn test_json_object_converts_to_any_value_map() {
        assert_eq!(
            json_value_to_any_value(&json!({"key": "val", "skipped": null})),
            Some(map(vec![("key", AnyValue::from("val"))]))
        );
        assert_eq!(json_value_to_any_value(&json!({})), Some(map(vec![])));
    }

    #[test]
    fn test_json_array_of_objects_converts_to_nested_any_value() {
        let value = json!([
            {"role": "user", "parts": [{"type": "text", "content": "hi"}]},
            {"role": "assistant", "count": 2}
        ]);

        assert_eq!(
            json_value_to_any_value(&value),
            Some(AnyValue::ListAny(Box::new(vec![
                map(vec![
                    ("role", AnyValue::from("user")),
                    (
                        "parts",
                        AnyValue::ListAny(Box::new(vec![map(vec![
                            ("type", AnyValue::from("text")),
                            ("content", AnyValue::from("hi")),
                        ])])),
                    ),
                ]),
                map(vec![
                    ("role", AnyValue::from("assistant")),
                    ("count", AnyValue::Int(2)),
                ]),
            ])))
        );
    }

    /// Helper to find an attribute by key in a list of log attributes
    fn find_attr<'a>(attrs: &'a [LogAttribute], key: &str) -> Option<&'a AnyValue> {
        attrs
            .iter()
            .find(|(k, _)| k.as_str() == key)
            .map(|(_, v)| v)
    }

    #[test]
    fn test_flatten_resource_attributes() {
        let attributes = vec![
            SampleAttribute {
                name: "service.name".to_owned(),
                value: Some(json!("my-service")),
                r#type: None,
                live_check_result: None,
            },
            SampleAttribute {
                name: "service.version".to_owned(),
                value: Some(json!("1.2.3")),
                r#type: None,
                live_check_result: None,
            },
            SampleAttribute {
                name: "host.cpu.count".to_owned(),
                value: Some(json!(4)),
                r#type: None,
                live_check_result: None,
            },
            SampleAttribute {
                name: "host.ip".to_owned(),
                value: Some(json!(["10.0.0.1", "192.168.1.1"])),
                r#type: None,
                live_check_result: None,
            },
            SampleAttribute {
                name: "host.labels".to_owned(),
                value: Some(json!({"zone": "a", "tags": ["x", null]})),
                r#type: None,
                live_check_result: None,
            },
            SampleAttribute {
                name: "host.name".to_owned(),
                value: None, // no value, should be skipped
                r#type: None,
                live_check_result: None,
            },
        ];

        let attrs = flatten_resource_attributes(&attributes);

        assert_eq!(
            find_attr(&attrs, "service.name"),
            Some(&AnyValue::from("my-service"))
        );
        assert_eq!(
            find_attr(&attrs, "service.version"),
            Some(&AnyValue::from("1.2.3"))
        );
        assert_eq!(find_attr(&attrs, "host.cpu.count"), Some(&AnyValue::Int(4)));
        assert_eq!(
            find_attr(&attrs, "host.ip"),
            Some(&AnyValue::ListAny(Box::new(vec![
                AnyValue::from("10.0.0.1"),
                AnyValue::from("192.168.1.1"),
            ])))
        );
        assert_eq!(
            find_attr(&attrs, "host.labels"),
            Some(&map(vec![
                ("zone", AnyValue::from("a")),
                (
                    "tags",
                    AnyValue::ListAny(Box::new(vec![AnyValue::from("x")]))
                ),
            ]))
        );
        // host.name had no value, should not be present
        assert_eq!(find_attr(&attrs, "host.name"), None);
    }

    #[test]
    fn test_flatten_resource_attributes_empty() {
        let attrs = flatten_resource_attributes(&[]);
        assert!(attrs.is_empty());
    }

    /// Findings on a resource sample must carry that resource's attributes,
    /// the same way findings on span/metric/log samples carry their parent
    /// resource's attributes.
    #[test]
    fn test_resource_sample_finding_carries_resource_attributes() {
        let resource = SampleResource {
            attributes: vec![
                SampleAttribute {
                    name: "service.name".to_owned(),
                    value: Some(json!("my-test-service")),
                    r#type: None,
                    live_check_result: None,
                },
                SampleAttribute {
                    name: "deployment.environment.name".to_owned(),
                    value: Some(json!("production")),
                    r#type: None,
                    live_check_result: None,
                },
            ],
            live_check_result: None,
        };
        let parent_signal = Sample::Resource(resource.clone());

        // Mirrors how `emit_finding` derives a finding's resource attributes.
        let attrs = parent_signal
            .resource()
            .map(|r| flatten_resource_attributes(&r.attributes))
            .unwrap_or_default();

        assert_eq!(
            find_attr(&attrs, "service.name"),
            Some(&AnyValue::from("my-test-service"))
        );
        assert_eq!(
            find_attr(&attrs, "deployment.environment.name"),
            Some(&AnyValue::from("production"))
        );

        // A sample with no resource still yields no resource attributes.
        let orphan = Sample::Span(create_test_span("test.span"));
        assert!(orphan
            .resource()
            .map(|r| flatten_resource_attributes(&r.attributes))
            .unwrap_or_default()
            .is_empty());
    }

    #[test]
    fn test_emit_finding_with_resource_sample() {
        let emitter = OtlpEmitter::new_stdout();
        let sample = SampleResource {
            attributes: vec![SampleAttribute {
                name: "service.name".to_owned(),
                value: Some(json!("my-test-service")),
                r#type: None,
                live_check_result: None,
            }],
            live_check_result: None,
        };
        let parent_signal = Sample::Resource(sample.clone());
        let sample_ref = SampleRef::Resource(&sample);
        let finding = create_test_finding(
            "test_finding",
            "This is a test finding on a resource",
            FindingLevel::Violation,
            Some("resource"),
            None,
            None,
        );

        emitter.emit_finding(&finding, &sample_ref, &parent_signal);

        assert!(emitter.shutdown().is_ok());
    }

    #[test]
    fn test_service_to_resource_attributes_full() {
        use crate::generated::entities::{
            Service, SERVICE_CRITICALITY, SERVICE_NAME, SERVICE_VERSION,
        };

        let service = Service {
            name: "my-service".to_owned(),
            version: Some("1.2.3".to_owned()),
            criticality: Some(ServiceCriticality::Low),
        };

        let attrs = service.to_resource_attributes();
        assert_eq!(attrs.len(), 3);
        assert_eq!(attrs[0].key.as_str(), SERVICE_NAME);
        assert_eq!(attrs[0].value.as_str().as_ref(), "my-service");
        assert_eq!(attrs[1].key.as_str(), SERVICE_CRITICALITY);
        assert_eq!(attrs[1].value.as_str().as_ref(), "low");
        assert_eq!(attrs[2].key.as_str(), SERVICE_VERSION);
        assert_eq!(attrs[2].value.as_str().as_ref(), "1.2.3");
    }

    #[test]
    fn test_service_to_resource_attributes_no_version() {
        use crate::generated::entities::{Service, SERVICE_NAME};

        let service = Service {
            name: "my-service".to_owned(),
            version: None,
            criticality: None,
        };

        let attrs = service.to_resource_attributes();
        assert_eq!(attrs.len(), 1);
        assert_eq!(attrs[0].key.as_str(), SERVICE_NAME);
    }

    #[test]
    #[serial_test::serial(env)]
    fn test_weaver_resource_detector_default() {
        use crate::generated::entities::{SERVICE_CRITICALITY, SERVICE_NAME, SERVICE_VERSION};

        // Remove env vars to ensure we get defaults
        std::env::remove_var("OTEL_SERVICE_NAME");
        std::env::remove_var("OTEL_RESOURCE_ATTRIBUTES");

        let detector = WeaverResourceDetector;
        let resource = detector.detect();

        // Should include service.name="weaver" and service.version=CARGO_PKG_VERSION
        let schema_url = resource.schema_url();
        assert!(schema_url.is_none());

        let attrs: Vec<_> = resource.iter().collect();
        let name_attr = attrs
            .iter()
            .find(|(k, _)| k.as_str() == SERVICE_NAME)
            .expect("should have service.name");
        assert_eq!(name_attr.1.as_str().as_ref(), "weaver");

        let criticality_attr = attrs
            .iter()
            .find(|(k, _)| k.as_str() == SERVICE_CRITICALITY)
            .expect("should have service.criticality");
        assert_eq!(criticality_attr.1.as_str().as_ref(), "low");

        let version_attr = attrs
            .iter()
            .find(|(k, _)| k.as_str() == SERVICE_VERSION)
            .expect("should have service.version");
        assert_eq!(version_attr.1.as_str().as_ref(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    #[serial_test::serial(env)]
    fn test_weaver_resource_detector_with_user_service_name() {
        use crate::generated::entities::{SERVICE_NAME, SERVICE_VERSION};

        // Set OTEL_SERVICE_NAME to simulate user providing their own
        std::env::set_var("OTEL_SERVICE_NAME", "user-service");

        let detector = WeaverResourceDetector;
        let resource = detector.detect();

        let attrs: Vec<_> = resource.iter().collect();

        // Should NOT include service.name (user provided their own)
        let name_attr = attrs.iter().find(|(k, _)| k.as_str() == SERVICE_NAME);
        assert!(
            name_attr.is_none(),
            "service.name should not be set when user provides their own"
        );

        // Should still include service.version
        let version_attr = attrs
            .iter()
            .find(|(k, _)| k.as_str() == SERVICE_VERSION)
            .expect("should still have service.version even when user provides service.name");
        assert_eq!(version_attr.1.as_str().as_ref(), env!("CARGO_PKG_VERSION"));

        // Clean up
        std::env::remove_var("OTEL_SERVICE_NAME");
    }

    #[test]
    #[serial_test::serial(env)]
    fn test_weaver_resource_detector_with_resource_attributes_env() {
        use crate::generated::entities::{SERVICE_NAME, SERVICE_VERSION};

        std::env::remove_var("OTEL_SERVICE_NAME");
        std::env::set_var(
            "OTEL_RESOURCE_ATTRIBUTES",
            "service.name=custom,deployment.environment=prod",
        );

        let detector = WeaverResourceDetector;
        let resource = detector.detect();

        let attrs: Vec<_> = resource.iter().collect();

        // Should NOT include service.name (user provided via OTEL_RESOURCE_ATTRIBUTES)
        let name_attr = attrs.iter().find(|(k, _)| k.as_str() == SERVICE_NAME);
        assert!(
            name_attr.is_none(),
            "service.name should not be set when user provides via OTEL_RESOURCE_ATTRIBUTES"
        );

        // Should still include service.version
        let version_attr = attrs
            .iter()
            .find(|(k, _)| k.as_str() == SERVICE_VERSION)
            .expect("should still have service.version");
        assert_eq!(version_attr.1.as_str().as_ref(), env!("CARGO_PKG_VERSION"));

        // Clean up
        std::env::remove_var("OTEL_RESOURCE_ATTRIBUTES");
    }

    #[test]
    fn test_sample_ref_types() {
        use crate::SampleType;

        let attr_sample = create_test_attribute("test");
        assert_eq!(
            SampleRef::Attribute(&attr_sample).sample_type(),
            SampleType::Attribute
        );

        let span_sample = create_test_span("test");
        assert_eq!(
            SampleRef::Span(&span_sample).sample_type(),
            SampleType::Span
        );

        let event_sample = SampleSpanEvent {
            resource: None,
            instrumentation_scope: None,
            name: "test".to_owned(),
            attributes: vec![],
            live_check_result: None,
            timestamp: None,
        };
        assert_eq!(
            SampleRef::SpanEvent(&event_sample).sample_type(),
            SampleType::SpanEvent
        );

        let link_sample = SampleSpanLink {
            resource: None,
            instrumentation_scope: None,
            attributes: vec![],
            live_check_result: None,
            trace_id: None,
            span_id: None,
        };
        assert_eq!(
            SampleRef::SpanLink(&link_sample).sample_type(),
            SampleType::SpanLink
        );

        let resource_sample = SampleResource {
            attributes: vec![],
            live_check_result: None,
        };
        assert_eq!(
            SampleRef::Resource(&resource_sample).sample_type(),
            SampleType::Resource
        );
    }
}
