// SPDX-License-Identifier: Apache-2.0

//! This crate provides the weaver_live_check library

use std::borrow::Cow;
use std::rc::Rc;

use finding_modifier::FindingModifier;
use live_checker::LiveChecker;
use miette::Diagnostic;
use sample_attribute::SampleAttribute;
use sample_instrumentation_scope::SampleInstrumentationScope;
use sample_log::SampleLog;
use sample_metric::{
    SampleExemplar, SampleExponentialHistogramDataPoint, SampleHistogramDataPoint, SampleMetric,
    SampleNumberDataPoint,
};
use sample_profile::SampleProfile;
use sample_resource::SampleResource;
use sample_span::{SampleSpan, SampleSpanEvent, SampleSpanLink};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::matcher::{MatchInfo, SampleMatch, SignalKind};
use weaver_checker::{FindingLevel, PolicyFinding};
use weaver_common::diagnostic::{DiagnosticMessage, DiagnosticMessages};
use weaver_forge::{
    v1::registry::{ResolvedGroup, ResolvedRegistry},
    v2::registry::ForgeResolvedRegistry,
};
use weaver_semconv::{
    v1::{attribute::AttributeType, group::InstrumentSpec, stability::Stability},
    v2::deprecated::Deprecated,
};

/// Serializes an enum value to its serde name, for example `internal`.
pub(crate) fn enum_name<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(JsonValue::String(name)) => name,
        _ => String::new(),
    }
}

/// Advisors for live checks
pub mod advice;
/// Runs CEL expressions against samples.
pub mod cel;
/// Finding modifier engine (overrides and filters).
pub mod finding_modifier;
/// Generated types, constants, and log record builders for live check findings
pub mod generated;
pub use generated::attributes::{FindingId, SampleType, SignalType};
/// An ingester that reads samples from a JSON file.
pub mod json_file_ingester;
/// An ingester that reads samples from standard input.
pub mod json_stdin_ingester;
/// Live checker
pub mod live_checker;
/// Matchers from the live-check config.
pub mod matcher;
/// OTLP logger for emitting policy findings as log records
pub mod otlp_logger;
/// The intermediary format for attributes
pub mod sample_attribute;
/// An intermediary format for instrumentation scope metadata.
pub mod sample_instrumentation_scope;
/// The intermediary format for logs
pub mod sample_log;
/// The intermediary format for metrics
pub mod sample_metric;
/// The intermediary format for profiles
pub mod sample_profile;
/// An intermediary format for resources
pub mod sample_resource;
/// The intermediary format for spans
pub mod sample_span;
/// Statistics tracking for live check reports
mod stats;
/// An ingester that reads attribute names from a text file.
pub mod text_file_ingester;
/// An ingester that reads attribute names from standard input.
pub mod text_stdin_ingester;

// Re-export statistics types from stats module
pub use stats::{
    CoverageScope, CumulativeStatistics, DisabledStatistics, LiveCheckStatistics, MatcherStatistics,
};

/// Attribute key in advice context
pub const ATTRIBUTE_KEY_ADVICE_CONTEXT_KEY: &str = "attribute_key";
/// Attribute value key in advice context
pub const ATTRIBUTE_VALUE_ADVICE_CONTEXT_KEY: &str = "attribute_value";
///Attribute type key in advice context
pub const ATTRIBUTE_TYPE_ADVICE_CONTEXT_KEY: &str = "attribute_type";
/// Deprecation key in advice context, holds the structured `deprecated` value
pub const DEPRECATED_ADVICE_CONTEXT_KEY: &str = "deprecated";
/// Stability key in advice context
pub const STABILITY_ADVICE_CONTEXT_KEY: &str = "stability";
/// Unit key in advice context
pub const UNIT_ADVICE_CONTEXT_KEY: &str = "unit";
/// Instrument key in advice context
pub const INSTRUMENT_ADVICE_CONTEXT_KEY: &str = "instrument";
/// Expected value key in advice context
pub const EXPECTED_VALUE_ADVICE_CONTEXT_KEY: &str = "expected";
/// Actual value key in advice context
pub const ACTUAL_VALUE_ADVICE_CONTEXT_KEY: &str = "actual";
/// Span kind key in advice context
pub const SPAN_KIND_ADVICE_CONTEXT_KEY: &str = "span_kind";
/// Span type key in advice context
pub const SPAN_TYPE_ADVICE_CONTEXT_KEY: &str = "span_type";
/// Event name key in advice context
pub const EVENT_NAME_ADVICE_CONTEXT_KEY: &str = "event_name";
/// Metric name key in advice context
pub const METRIC_NAME_ADVICE_CONTEXT_KEY: &str = "metric_name";
/// Entity type key in advice context
pub const ENTITY_TYPE_ADVICE_CONTEXT_KEY: &str = "entity_type";
/// Schema url key in advice context
pub const SCHEMA_URL_ADVICE_CONTEXT_KEY: &str = "schema_url";

/// Embedded default live check rego policies
pub const DEFAULT_LIVE_CHECK_REGO: &str =
    include_str!("../../../defaults/policies/live_check_advice/otel.rego");

/// Default live check rego policy path - used in error messages
pub const DEFAULT_LIVE_CHECK_REGO_POLICY_PATH: &str =
    "defaults/policies/live_check_advice/otel.rego";

/// Embedded rego helpers in the `live_check_advice.builtin` package, loaded with every policy
pub const DEFAULT_LIVE_CHECK_REGO_HELPERS: &str =
    include_str!("../../../defaults/policies/live_check_advice/builtin.rego");

/// Rego helpers path - used in error messages
pub const DEFAULT_LIVE_CHECK_REGO_HELPERS_PATH: &str =
    "defaults/policies/live_check_advice/builtin.rego";

/// Embedded default live check jq preprocessor
pub const DEFAULT_LIVE_CHECK_JQ: &str = include_str!("../../../defaults/jq/advice.jq");

/// Versioned enum for the registry
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum VersionedRegistry {
    /// v1 ResolvedRegistry
    V1(Box<ResolvedRegistry>),
    /// v2 ForgeResolvedRegistry
    V2(Box<ForgeResolvedRegistry>),
}

/// Versioned enum for the attribute
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum VersionedAttribute {
    /// v1 Attribute
    V1(weaver_resolved_schema::v1::attribute::Attribute),
    /// v2 Attribute
    V2(weaver_forge::v2::attribute::Attribute),
}

impl VersionedAttribute {
    /// Get the name/key of the attribute
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            VersionedAttribute::V1(attr) => &attr.name,
            VersionedAttribute::V2(attr) => &attr.key,
        }
    }

    /// Get the type of the attribute
    #[must_use]
    pub fn r#type(&self) -> Cow<'_, AttributeType> {
        match self {
            VersionedAttribute::V1(attr) => Cow::Borrowed(&attr.r#type),
            VersionedAttribute::V2(attr) => Cow::Owned(
                weaver_semconv::convert::v2_attribute_type_to_v1(attr.r#type.clone()),
            ),
        }
    }

    /// Get the deprecated field of the attribute
    #[must_use]
    pub fn deprecated(&self) -> Option<Cow<'_, Deprecated>> {
        match self {
            VersionedAttribute::V1(attr) => attr.deprecated.clone().map(|d| Cow::Owned(d.into())),
            VersionedAttribute::V2(attr) => attr.common.deprecated.as_ref().map(Cow::Borrowed),
        }
    }

    /// Get the stability field of the attribute
    #[must_use]
    pub fn stability(&self) -> Option<Stability> {
        match self {
            VersionedAttribute::V1(attr) => attr.stability.clone(),
            VersionedAttribute::V2(attr) => Some(attr.common.stability.clone().into()),
        }
    }
}

/// Versioned enum for the signal
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
#[allow(clippy::large_enum_variant, reason = "always held in an Rc")]
pub enum VersionedSignal {
    /// v1 ResolvedGroup
    Group(Box<ResolvedGroup>),
    /// v2 signal
    V2(MatchedSignalV2),
}

/// A v2 signal definition matched to a sample.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum MatchedSignalV2 {
    /// A materialized metric.
    Metric(weaver_forge::v2::metric::Metric),
    /// A materialized span.
    Span(weaver_forge::v2::span::Span),
    /// A materialized event.
    Event(weaver_forge::v2::event::Event),
}

impl VersionedSignal {
    /// The name of the signal: a span type, a metric or event name, or a v1
    /// group id
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            VersionedSignal::Group(group) => &group.as_ref().id,
            VersionedSignal::V2(MatchedSignalV2::Metric(metric)) => &metric.name,
            VersionedSignal::V2(MatchedSignalV2::Span(span)) => &span.r#type,
            VersionedSignal::V2(MatchedSignalV2::Event(event)) => &event.name,
        }
    }

    /// Get the deprecated field of the signal
    #[must_use]
    pub fn deprecated(&self) -> Option<Cow<'_, Deprecated>> {
        match self {
            VersionedSignal::Group(group) => group
                .as_ref()
                .deprecated
                .clone()
                .map(|d| Cow::Owned(d.into())),
            VersionedSignal::V2(MatchedSignalV2::Metric(metric)) => {
                metric.common.deprecated.as_ref().map(Cow::Borrowed)
            }
            VersionedSignal::V2(MatchedSignalV2::Span(span)) => {
                span.common.deprecated.as_ref().map(Cow::Borrowed)
            }
            VersionedSignal::V2(MatchedSignalV2::Event(event)) => {
                event.common.deprecated.as_ref().map(Cow::Borrowed)
            }
        }
    }

    /// Get the stability field of the signal
    #[must_use]
    pub fn stability(&self) -> Option<Stability> {
        match self {
            VersionedSignal::Group(group) => group.as_ref().stability.clone(),
            VersionedSignal::V2(MatchedSignalV2::Metric(metric)) => {
                Some(metric.common.stability.clone().into())
            }
            VersionedSignal::V2(MatchedSignalV2::Span(span)) => {
                Some(span.common.stability.clone().into())
            }
            VersionedSignal::V2(MatchedSignalV2::Event(event)) => {
                Some(event.common.stability.clone().into())
            }
        }
    }

    /// Get the instrument field of the signal, if applicable
    #[must_use]
    pub fn instrument(&self) -> Option<InstrumentSpec> {
        match self {
            VersionedSignal::Group(group) => group.as_ref().instrument.clone(),
            VersionedSignal::V2(MatchedSignalV2::Metric(metric)) => Some(
                weaver_semconv::convert::v2_instrument_to_v1(metric.instrument),
            ),
            VersionedSignal::V2(MatchedSignalV2::Span(_)) => None,
            VersionedSignal::V2(MatchedSignalV2::Event(_)) => None,
        }
    }

    /// Get the unit field of the signal, if applicable
    #[must_use]
    pub fn unit(&self) -> Option<&String> {
        match self {
            VersionedSignal::Group(group) => group.as_ref().unit.as_ref(),
            VersionedSignal::V2(MatchedSignalV2::Metric(metric)) => Some(&metric.unit),
            VersionedSignal::V2(MatchedSignalV2::Span(_)) => None,
            VersionedSignal::V2(MatchedSignalV2::Event(_)) => None,
        }
    }
}

/// Versioned enum for an entity definition
#[derive(Debug, Clone, PartialEq)]
pub enum VersionedEntity {
    /// v1 entity — a ResolvedGroup with GroupType::Entity
    V1(Box<ResolvedGroup>),
    /// v2 entity
    V2(Box<weaver_forge::v2::entity::Entity>),
}

/// Weaver live check errors
#[derive(thiserror::Error, Debug, Clone, PartialEq, Serialize, Diagnostic)]
#[non_exhaustive]
pub enum Error {
    /// Configuration error.
    #[error("Configuration error. {error}")]
    ConfigError {
        /// The error that occurred.
        error: String,
    },

    /// Generic ingest error.
    #[error("Fatal error during ingest. {error}")]
    IngestError {
        /// The error that occurred.
        error: String,
    },

    /// Attempt to Ingest an empty line.
    #[error("Attempt to ingest an empty line.")]
    IngestEmptyLine,

    /// Advice error.
    #[error("Fatal error from Advisor. {error}")]
    AdviceError {
        /// The error that occurred.
        error: String,
    },

    /// Output error.
    #[error("Output error. {error}")]
    OutputError {
        /// The error that occurred.
        error: String,
    },

    /// Two matchers declare the same id.
    #[error("Matcher `{id}` is declared more than once.")]
    DuplicateMatcher {
        /// The repeated matcher id.
        id: String,
    },

    /// A matcher's `when` expression does not compile.
    #[error("Matcher `{id}`: {error}")]
    InvalidMatcherExpression {
        /// The matcher id.
        id: String,
        /// The error that occurred.
        error: String,
    },

    /// Matchers are configured against a v1 registry.
    #[error("Matchers require a v2 registry. Matcher `{id}` cannot be used with the registry under check.")]
    MatchersRequireV2Registry {
        /// The id of the first matcher declared.
        id: String,
    },

    /// `search_all_attributes` is set against a v1 registry.
    #[error("`search_all_attributes` requires a v2 registry. A v1 registry has no dependencies to search.")]
    SearchAllAttributesRequiresV2Registry,

    /// `coverage` is configured against a v1 registry.
    #[error("The `coverage` settings require a v2 registry.")]
    CoverageRequiresV2Registry,

    /// The `coverage` patterns select nothing from the registry.
    #[error("The `coverage` patterns match no attribute, metric, event or span in the registry.")]
    CoverageScopeEmpty,

    /// `coverage.fail_below` is not a fraction.
    #[error("`coverage.fail_below` must be between 0 and 1, got {value}.")]
    InvalidCoverageThreshold {
        /// The configured value.
        value: f32,
    },

    /// A matcher sets `signal` for a sample type that has no signal.
    #[error("Matcher `{id}` sets `signal`, which a `{sample_type}` matcher does not allow. Use `attribute_groups` instead.")]
    MatcherSignalNotAllowed {
        /// The matcher id.
        id: String,
        /// The sample type the matcher applies to.
        sample_type: String,
    },

    /// A matcher's `signal` is not in the registry.
    #[error(
        "Matcher `{id}` names the signal `{signal}`, which is not {expected} in the registry."
    )]
    UnknownMatcherSignal {
        /// The matcher id.
        id: String,
        /// The signal the matcher names.
        signal: String,
        /// The kind of signal it must name, for example `a span or span refinement`.
        expected: String,
    },

    /// A matcher's `attribute_groups` names a group that is not in the registry.
    #[error("Matcher `{id}` names the attribute group `{attribute_group}`, which is not in the registry.")]
    UnknownMatcherAttributeGroup {
        /// The matcher id.
        id: String,
        /// The attribute group the matcher names.
        attribute_group: String,
    },
}

impl From<Error> for DiagnosticMessages {
    fn from(error: Error) -> Self {
        DiagnosticMessages::new(vec![DiagnosticMessage::new(error)])
    }
}

/// Ingesters implement a trait that returns an iterator of samples
pub trait Ingester {
    /// Ingest data and return an iterator of the output type
    fn ingest(&self) -> Result<Box<dyn Iterator<Item = Sample>>, Error>;
}

/// Live-check Sample root items.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Sample {
    /// A sample attribute
    Attribute(SampleAttribute),
    /// A sample span
    Span(SampleSpan),
    /// A sample span event
    SpanEvent(SampleSpanEvent),
    /// A sample span link
    SpanLink(SampleSpanLink),
    /// A sample resource
    Resource(SampleResource),
    /// An instrumentation scope that produced telemetry signals
    InstrumentationScope(SampleInstrumentationScope),
    /// A sample metric
    Metric(SampleMetric),
    /// A sample log
    Log(SampleLog),
    /// A sample profile
    Profile(SampleProfile),
}

/// Represents a sample entity with a reference to the inner type.
/// These entities can all be augmented with a live check result.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SampleRef<'a> {
    /// A sample attribute
    Attribute(&'a SampleAttribute),
    /// A sample span
    Span(&'a SampleSpan),
    /// A sample span event
    SpanEvent(&'a SampleSpanEvent),
    /// A sample span link
    SpanLink(&'a SampleSpanLink),
    /// A sample resource
    Resource(&'a SampleResource),
    /// An instrumentation scope that produced telemetry signals
    InstrumentationScope(&'a SampleInstrumentationScope),
    /// A sample metric
    Metric(&'a SampleMetric),
    /// A sample number data point
    NumberDataPoint(&'a SampleNumberDataPoint),
    /// A sample histogram data point
    HistogramDataPoint(&'a SampleHistogramDataPoint),
    /// A sample Exponential Histogram data point
    ExponentialHistogramDataPoint(&'a SampleExponentialHistogramDataPoint),
    /// A sample exemplar
    Exemplar(&'a SampleExemplar),
    /// A sample log
    Log(&'a SampleLog),
    /// A sample profile
    Profile(&'a SampleProfile),
}

impl SampleRef<'_> {
    /// Returns the sample name, if available for this sample type.
    ///
    /// For attributes this is the attribute key, for instrumentation scopes
    /// it is the scope name, and for spans/metrics/events it is the signal
    /// name. Sub-signal types (data points, exemplars, span links, resources)
    /// have no name.
    #[must_use]
    pub fn sample_name(&self) -> Option<&str> {
        match self {
            SampleRef::Attribute(attr) => Some(&attr.name),
            SampleRef::Span(span) => Some(&span.name),
            SampleRef::SpanEvent(event) => Some(&event.name),
            SampleRef::InstrumentationScope(scope) => Some(&scope.name),
            SampleRef::Metric(metric) => Some(&metric.name),
            SampleRef::Log(log) => Some(&log.event_name),
            _ => None,
        }
    }

    /// Whether this sample is expected to resolve a registry signal. When it
    /// is, no signal is a gap. A log with no `event_name` is not expected to.
    #[must_use]
    pub fn expects_signal(&self) -> bool {
        match self {
            SampleRef::Log(log) => !log.event_name.is_empty(),
            other => SignalKind::for_sample_type(other.sample_type()).is_some(),
        }
    }

    /// Returns the sample type.
    #[must_use]
    pub fn sample_type(&self) -> SampleType {
        match self {
            SampleRef::Attribute(_) => SampleType::Attribute,
            SampleRef::Span(_) => SampleType::Span,
            SampleRef::SpanEvent(_) => SampleType::SpanEvent,
            SampleRef::SpanLink(_) => SampleType::SpanLink,
            SampleRef::Resource(_) => SampleType::Resource,
            SampleRef::InstrumentationScope(_) => SampleType::InstrumentationScope,
            SampleRef::Metric(_) => SampleType::Metric,
            SampleRef::NumberDataPoint(_) => SampleType::NumberDataPoint,
            SampleRef::HistogramDataPoint(_) => SampleType::HistogramDataPoint,
            SampleRef::ExponentialHistogramDataPoint(_) => {
                SampleType::ExponentialHistogramDataPoint
            }
            SampleRef::Exemplar(_) => SampleType::Exemplar,
            SampleRef::Log(_) => SampleType::Log,
            SampleRef::Profile(_) => SampleType::Profile,
        }
    }
}

impl Sample {
    /// Returns the signal type or None if sample
    /// does not capture a whole signal.
    #[must_use]
    pub fn signal_type(&self) -> Option<String> {
        match self {
            Sample::Attribute(_) => None, // not a signal
            Sample::Span(_) => Some(SignalType::Span.to_string()),
            Sample::SpanEvent(_) => None,
            Sample::SpanLink(_) => None,
            Sample::Resource(_) => Some(SignalType::Resource.to_string()),
            Sample::InstrumentationScope(_) => None,
            Sample::Metric(_) => Some(SignalType::Metric.to_string()),
            Sample::Log(_) => Some(SignalType::Log.to_string()),
            Sample::Profile(_) => Some(SignalType::Profile.to_string()),
        }
    }

    /// Returns the resource associated with this sample, if any.
    ///
    /// For span/metric/log samples this is the parent resource; a resource
    /// sample is its own resource.
    #[must_use]
    pub fn resource(&self) -> Option<&SampleResource> {
        match self {
            Sample::Resource(r) => Some(r),
            _ => self.shared_resource().map(Rc::as_ref),
        }
    }

    /// Returns the shared parent resource of a signal sample.
    pub(crate) fn shared_resource(&self) -> Option<&Rc<SampleResource>> {
        match self {
            Sample::Span(s) => s.resource.as_ref(),
            Sample::Metric(m) => m.resource.as_ref(),
            Sample::Log(l) => l.resource.as_ref(),
            Sample::Profile(p) => p.resource.as_ref(),
            _ => None,
        }
    }

    /// Returns the instrumentation scope that produced the signal, if available.
    #[must_use]
    pub fn instrumentation_scope(&self) -> Option<&SampleInstrumentationScope> {
        self.shared_instrumentation_scope().map(Rc::as_ref)
    }

    /// Returns the shared instrumentation scope of a signal sample.
    pub(crate) fn shared_instrumentation_scope(&self) -> Option<&Rc<SampleInstrumentationScope>> {
        match self {
            Sample::Span(s) => s.instrumentation_scope.as_ref(),
            Sample::Metric(m) => m.instrumentation_scope.as_ref(),
            Sample::Log(l) => l.instrumentation_scope.as_ref(),
            Sample::Profile(p) => p.instrumentation_scope.as_ref(),
            _ => None,
        }
    }

    /// Returns the signal name as a string or None if sample
    /// does not capture a whole signal.
    #[must_use]
    pub fn signal_name(&self) -> Option<String> {
        match self {
            Sample::Attribute(_) => None,                  // not a signal
            Sample::Span(span) => Some(span.name.clone()), // TODO: update to type once added
            Sample::SpanEvent(_) => None,
            Sample::SpanLink(_) => None,
            Sample::Resource(_) => None,
            Sample::InstrumentationScope(_) => None,
            Sample::Metric(metric) => Some(metric.name.clone()),
            Sample::Log(log) => Some(log.event_name.clone()),
            Sample::Profile(_) => None,
        }
    }

    /// Returns the trace and span IDs associated with a signal, if available.
    #[must_use]
    pub fn trace_context_ids(&self) -> Option<(&str, &str)> {
        match self {
            Sample::Span(span) => span.trace_id.as_deref().zip(span.span_id.as_deref()),
            Sample::Log(log) => log.trace_id.as_deref().zip(log.span_id.as_deref()),
            _ => None,
        }
    }
}

// Dispatch the live check to the sample type
impl LiveCheckRunner for Sample {
    fn run_live_check(
        &mut self,
        live_checker: &mut LiveChecker,
        stats: &mut LiveCheckStatistics,
        parent: Option<Rc<SampleMatch>>,
        parent_signal: &Sample,
    ) -> Result<(), Error> {
        match self {
            Sample::Attribute(attribute) => {
                attribute.run_live_check(live_checker, stats, parent, parent_signal)
            }
            Sample::Span(span) => span.run_live_check(live_checker, stats, parent, parent_signal),
            Sample::SpanEvent(span_event) => {
                span_event.run_live_check(live_checker, stats, parent, parent_signal)
            }
            Sample::SpanLink(span_link) => {
                span_link.run_live_check(live_checker, stats, parent, parent_signal)
            }
            Sample::Resource(resource) => {
                resource.run_live_check(live_checker, stats, parent, parent_signal)
            }
            Sample::InstrumentationScope(scope) => {
                scope.run_live_check(live_checker, stats, parent, parent_signal)
            }
            Sample::Metric(metric) => {
                metric.run_live_check(live_checker, stats, parent, parent_signal)
            }
            Sample::Log(log) => log.run_live_check(live_checker, stats, parent, parent_signal),
            Sample::Profile(profile) => {
                profile.run_live_check(live_checker, stats, parent, parent_signal)
            }
        }
    }
}

/// Represents a live check result
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LiveCheckResult {
    /// Advice on the entity
    pub all_advice: Vec<PolicyFinding>,
    /// The highest advice level
    pub highest_advice_level: Option<FindingLevel>,
    /// What the sample was compared with. Only whole samples have one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_info: Option<MatchInfo>,
}

impl LiveCheckResult {
    /// Create a new LiveCheckResult
    #[must_use]
    pub fn new() -> Self {
        LiveCheckResult {
            all_advice: Vec::new(),
            highest_advice_level: None,
            match_info: None,
        }
    }

    /// Add an advice to the result and update the highest advice level.
    ///
    /// When a `FindingModifier` is provided, the finding may be dropped
    /// (filter exclusion) before being stored.
    ///
    /// `sample` is the sample that produced this finding, used by
    /// `exclude_samples` filters to inspect and match on it.
    pub fn add_advice(
        &mut self,
        advice: PolicyFinding,
        modifier: Option<&FindingModifier>,
        sample: &SampleRef<'_>,
    ) {
        let advice = if let Some(modifier) = modifier {
            match modifier.apply(advice, sample) {
                Some(kept) => kept,
                None => return, // Excluded by filter
            }
        } else {
            advice
        };
        let level = advice.level;
        self.highest_advice_level = Some(
            self.highest_advice_level
                .map_or(level, |prev| prev.max(level)),
        );
        self.all_advice.push(advice);
    }

    /// Add a list of advice to the result and update the highest advice level.
    ///
    /// When a `FindingModifier` is provided, each finding may be dropped
    /// (filter exclusion) before being stored.
    pub fn add_advice_list(
        &mut self,
        advice: Vec<PolicyFinding>,
        modifier: Option<&FindingModifier>,
        sample: &SampleRef<'_>,
    ) {
        for advice in advice {
            self.add_advice(advice, modifier, sample);
        }
    }
}

impl Default for LiveCheckResult {
    fn default() -> Self {
        LiveCheckResult::new()
    }
}

/// A live check report for a set of samples
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LiveCheckReport {
    /// The live check samples
    pub samples: Vec<Sample>,
    /// The statistics for the report
    pub statistics: LiveCheckStatistics,
}

/// Samples implement this trait to run live checks on themselves
pub trait LiveCheckRunner {
    /// Run the live check
    fn run_live_check(
        &mut self,
        live_checker: &mut LiveChecker,
        stats: &mut LiveCheckStatistics,
        parent: Option<Rc<SampleMatch>>,
        parent_signal: &Sample,
    ) -> Result<(), Error>;
}

// Run checks on all items in a collection that implement LiveCheckRunner
impl<T: LiveCheckRunner> LiveCheckRunner for Vec<T> {
    fn run_live_check(
        &mut self,
        live_checker: &mut LiveChecker,
        stats: &mut LiveCheckStatistics,
        parent: Option<Rc<SampleMatch>>,
        parent_signal: &Sample,
    ) -> Result<(), Error> {
        for item in self.iter_mut() {
            item.run_live_check(live_checker, stats, parent.clone(), parent_signal)?;
        }
        Ok(())
    }
}

/// Samples implement this trait to run Advisors on themselves
pub trait Advisable {
    /// Get a reference to this entity as a SampleRef (for advisor calls)
    fn as_sample_ref(&self) -> SampleRef<'_>;

    /// Get entity type for statistics
    fn entity_type(&self) -> &str;

    /// Run advisors on this entity
    ///
    /// The result is not added to the statistics here. The caller can add its
    /// own findings first, so it adds the finished result itself.
    fn run_advisors(
        &mut self,
        live_checker: &mut LiveChecker,
        stats: &mut LiveCheckStatistics,
        parent: Option<Rc<SampleMatch>>,
        parent_signal: &Sample,
    ) -> Result<LiveCheckResult, Error> {
        let mut result = LiveCheckResult::new();

        for advisor in live_checker.advisors.iter_mut() {
            let advice_list = advisor.advise(
                self.as_sample_ref(),
                parent_signal,
                None,
                parent.as_ref().and_then(|c| c.signal.clone()),
                live_checker.otlp_emitter.clone(),
            )?;
            result.add_advice_list(
                advice_list,
                live_checker.finding_modifier.as_ref(),
                &self.as_sample_ref(),
            );
        }

        stats.inc_entity_count(self.entity_type());

        Ok(result)
    }
}

/// Get the JSON schema for the Sample struct
pub fn get_json_schema() -> Result<String, Error> {
    let schema = schemars::schema_for!(Sample);
    serde_json::to_string_pretty(&schema).map_err(|e| Error::OutputError {
        error: e.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sample_log::SampleLog;
    use sample_profile::SampleProfile;
    use sample_span::{SampleSpan, Status, StatusCode};
    use serde_json::json;
    use weaver_semconv::v1::group::SpanKindSpec;

    fn sample_log_with_timestamp(timestamp: Option<String>) -> SampleLog {
        SampleLog {
            event_name: "event".to_owned(),
            severity_number: None,
            severity_text: None,
            body: None,
            attributes: vec![],
            trace_id: None,
            span_id: None,
            instrumentation_scope: None,
            live_check_result: None,
            resource: None,
            timestamp,
        }
    }

    fn make_sample_profile() -> SampleProfile {
        SampleProfile {
            original_payload_format: "pprof".to_owned(),
            attributes: vec![],
            instrumentation_scope: None,
            live_check_result: None,
            resource: None,
        }
    }

    fn sample_span_with_trace_context(trace_id: Option<&str>, span_id: Option<&str>) -> SampleSpan {
        SampleSpan {
            name: "operation".to_owned(),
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
            trace_id: trace_id.map(str::to_owned),
            span_id: span_id.map(str::to_owned),
            parent_span_id: None,
            trace_state: None,
            start_time: None,
            end_time: None,
        }
    }

    fn test_resource() -> SampleResource {
        SampleResource {
            attributes: vec![SampleAttribute {
                name: "service.name".to_owned(),
                value: Some(json!("my-test-service")),
                r#type: None,
                live_check_result: None,
            }],
            live_check_result: None,
        }
    }

    #[test]
    fn test_sample_profile_signal_type() {
        let sample = Sample::Profile(make_sample_profile());
        assert_eq!(sample.signal_type(), Some(SignalType::Profile.to_string()));
    }

    #[test]
    fn test_sample_profile_signal_name_is_none() {
        let sample = Sample::Profile(make_sample_profile());
        assert_eq!(sample.signal_name(), None);
    }

    #[test]
    fn test_sample_profile_resource_is_none() {
        let sample = Sample::Profile(make_sample_profile());
        assert!(sample.resource().is_none());
    }

    #[test]
    fn test_sample_profile_instrumentation_scope_is_none() {
        let sample = Sample::Profile(make_sample_profile());
        assert!(sample.instrumentation_scope().is_none());
    }

    #[test]
    fn trace_context_ids_returns_span_context() {
        let sample = Sample::Span(sample_span_with_trace_context(
            Some("00000000000000000000000000000001"),
            Some("0000000000000001"),
        ));

        assert_eq!(
            sample.trace_context_ids(),
            Some(("00000000000000000000000000000001", "0000000000000001"))
        );
    }

    #[test]
    fn trace_context_ids_returns_log_context() {
        let mut log = sample_log_with_timestamp(None);
        log.trace_id = Some("00000000000000000000000000000002".to_owned());
        log.span_id = Some("0000000000000002".to_owned());

        assert_eq!(
            Sample::Log(log).trace_context_ids(),
            Some(("00000000000000000000000000000002", "0000000000000002"))
        );
    }

    #[test]
    fn trace_context_ids_returns_none_without_signal_context() {
        assert_eq!(
            Sample::Profile(make_sample_profile()).trace_context_ids(),
            None
        );
        assert_eq!(
            Sample::Span(sample_span_with_trace_context(
                Some("00000000000000000000000000000001"),
                None,
            ))
            .trace_context_ids(),
            None
        );
    }

    #[test]
    fn test_sample_ref_profile_sample_type() {
        let profile = make_sample_profile();
        let sample_ref = SampleRef::Profile(&profile);
        assert_eq!(sample_ref.sample_type(), SampleType::Profile);
    }

    #[test]
    fn report_serializes_captured_timestamp_on_its_source_sample() {
        let report = LiveCheckReport {
            samples: vec![Sample::Log(sample_log_with_timestamp(Some(
                "timestamp".to_owned(),
            )))],
            statistics: LiveCheckStatistics::Disabled(DisabledStatistics::default()),
        };

        let json = serde_json::to_value(report).expect("serialize report");
        assert_eq!(json["samples"][0]["log"]["timestamp"], "timestamp");
    }

    #[test]
    fn report_without_captured_timestamp_omits_it_from_samples() {
        let report = LiveCheckReport {
            samples: vec![Sample::Log(sample_log_with_timestamp(None))],
            statistics: LiveCheckStatistics::Disabled(DisabledStatistics::default()),
        };

        let json = serde_json::to_value(report).expect("serialize report");
        assert!(json["samples"][0]["log"].get("timestamp").is_none());
    }

    #[test]
    fn test_resource_sample_is_its_own_resource() {
        let resource = test_resource();
        let sample = Sample::Resource(resource.clone());

        assert_eq!(sample.resource(), Some(&resource));
    }

    #[test]
    fn test_signal_sample_returns_parent_resource() {
        let resource = test_resource();
        let span = SampleSpan {
            resource: Some(Rc::new(resource.clone())),
            ..sample_span_with_trace_context(None, None)
        };

        assert_eq!(Sample::Span(span).resource(), Some(&resource));
    }

    #[test]
    fn test_sample_without_resource_returns_none() {
        let sample = Sample::Attribute(SampleAttribute {
            name: "db.statement".to_owned(),
            value: None,
            r#type: None,
            live_check_result: None,
        });

        assert_eq!(sample.resource(), None);
    }

    fn v2_signals() -> [VersionedSignal; 3] {
        let metric = serde_json::from_value(json!({
            "name": "test.metric",
            "instrument": "counter",
            "unit": "s",
            "brief": "",
            "stability": "stable",
        }))
        .unwrap();
        let span = serde_json::from_value(json!({
            "type": "test.span",
            "kind": "client",
            "name": {},
            "brief": "",
            "stability": "development",
        }))
        .unwrap();
        let event = serde_json::from_value(json!({
            "name": "test.event",
            "brief": "",
            "stability": "stable",
        }))
        .unwrap();
        [
            VersionedSignal::V2(MatchedSignalV2::Metric(metric)),
            VersionedSignal::V2(MatchedSignalV2::Span(span)),
            VersionedSignal::V2(MatchedSignalV2::Event(event)),
        ]
    }

    #[test]
    fn test_v2_signal_accessors() {
        let [metric, span, event] = v2_signals();

        assert_eq!(metric.name(), "test.metric");
        assert_eq!(metric.stability(), Some(Stability::Stable));
        assert_eq!(metric.instrument(), Some(InstrumentSpec::Counter));
        assert_eq!(metric.unit().map(String::as_str), Some("s"));
        assert_eq!(metric.deprecated(), None);

        assert_eq!(span.name(), "test.span");
        assert_eq!(span.stability(), Some(Stability::Development));
        assert_eq!(span.instrument(), None);
        assert_eq!(span.unit(), None);
        assert_eq!(span.deprecated(), None);

        assert_eq!(event.name(), "test.event");
        assert_eq!(event.stability(), Some(Stability::Stable));
        assert_eq!(event.instrument(), None);
        assert_eq!(event.unit(), None);
        assert_eq!(event.deprecated(), None);
    }
}
