// SPDX-License-Identifier: Apache-2.0

//! Intermediary format for telemetry sample spans

use std::rc::Rc;

use cel::{Context, SerializationError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use weaver_checker::FindingLevel;
use weaver_semconv::v1::group::SpanKindSpec;

use crate::{
    advice::{add_entity_association_findings, FindingBuilder},
    cel::{attribute_map, bind_signal_context, Matchable},
    generated::attributes::FindingId,
    live_checker::LiveChecker,
    matcher::{SampleMatch, SignalKind},
    sample_attribute::SampleAttribute,
    sample_instrumentation_scope::SampleInstrumentationScope,
    sample_resource::SampleResource,
    Advisable, Error, LiveCheckResult, LiveCheckRunner, LiveCheckStatistics, MatchedSignalV2,
    Sample, SampleRef, SampleType, VersionedSignal, SPAN_TYPE_ADVICE_CONTEXT_KEY,
};

/// The status code of the span
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StatusCode {
    /// The status is unset
    #[default]
    Unset,
    /// The status is ok
    Ok,
    /// The status is error
    Error,
}

/// The status code and message of the span
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Status {
    /// The status code
    pub code: StatusCode,
    /// The status message
    pub message: String,
}

/// Represents a sample telemetry span parsed from any source
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SampleSpan {
    /// The name of the span
    pub name: String,
    /// The kind of the span
    pub kind: SpanKindSpec,
    /// The semantic convention span type reported by the OTLP span (development).
    #[serde(
        default,
        rename = "type",
        deserialize_with = "deserialize_span_type",
        skip_serializing_if = "Option::is_none"
    )]
    pub r#type: Option<String>,
    /// Status
    pub status: Option<Status>,
    /// The span's attributes
    #[serde(default)]
    pub attributes: Vec<SampleAttribute>,
    /// SpanEvents
    #[serde(default)]
    pub span_events: Vec<SampleSpanEvent>,
    /// SpanLinks
    #[serde(default)]
    pub span_links: Vec<SampleSpanLink>,
    /// Shared instrumentation scope that produced this span (not serialized).
    #[serde(skip)]
    pub instrumentation_scope: Option<Rc<SampleInstrumentationScope>>,
    /// Live check result
    pub live_check_result: Option<LiveCheckResult>,
    /// Reference to the parent resource (not serialized)
    #[serde(skip)]
    pub resource: Option<Rc<SampleResource>>,
    /// Trace ID from the OTLP span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    /// Span ID from the OTLP span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_id: Option<String>,
    /// Parent span ID from the OTLP span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_span_id: Option<String>,
    /// W3C tracestate from the OTLP span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_state: Option<String>,
    /// Start timestamp from the OTLP span in RFC3339 format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_time: Option<String>,
    /// End timestamp from the OTLP span in RFC3339 format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_time: Option<String>,
}

fn deserialize_span_type<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.filter(|value| !value.is_empty()))
}

impl Advisable for SampleSpan {
    fn as_sample_ref(&self) -> SampleRef<'_> {
        SampleRef::Span(self)
    }

    fn entity_type(&self) -> &str {
        "span"
    }
}

impl LiveCheckRunner for SampleSpan {
    fn run_live_check(
        &mut self,
        live_checker: &mut LiveChecker,
        stats: &mut LiveCheckStatistics,
        _parent: Option<Rc<SampleMatch>>,
        parent_signal: &Sample,
    ) -> Result<(), Error> {
        // A span with a type resolves to the span definition of that type. A
        // matcher's `signal` still replaces it, as it does for a metric name.
        let natural = self
            .r#type
            .as_deref()
            .and_then(|span_type| live_checker.find_span(span_type));
        let sample_match = Rc::new(live_checker.match_for(self, natural));
        live_checker.record_match(&sample_match);
        let mut result = self.run_advisors(
            live_checker,
            stats,
            Some(Rc::clone(&sample_match)),
            parent_signal,
        )?;
        if let Some(span_type) = self.r#type.as_deref() {
            if live_checker.is_v2() && sample_match.signal.is_none() {
                stats.add_non_registry_span_type(span_type);
                let finding = FindingBuilder::new(FindingId::MissingSpan)
                    .context(json!({ SPAN_TYPE_ADVICE_CONTEXT_KEY: span_type }))
                    .message(format!(
                        "Span type '{span_type}' does not exist in the registry."
                    ))
                    .level(FindingLevel::Violation)
                    .signal(parent_signal)
                    .build_and_emit(
                        &SampleRef::Span(self),
                        live_checker.otlp_emitter.as_deref(),
                        parent_signal,
                    );
                result.add_advice(
                    finding,
                    live_checker.finding_modifier.as_ref(),
                    &SampleRef::Span(self),
                );
            }
        }
        add_entity_association_findings(
            sample_match.signal.as_deref(),
            &SampleRef::Span(self),
            &mut result,
            live_checker,
            parent_signal,
        );
        sample_match.add_findings(
            &SampleRef::Span(self),
            &self.attributes,
            &mut result,
            live_checker,
            parent_signal,
        );
        self.live_check_result = Some(result);
        stats.maybe_add_live_check_result(self.live_check_result.as_ref());
        if let Some((id, base_id)) = sample_match.refinement() {
            stats.add_refinement_to_coverage(SignalKind::Span, id, base_id);
        } else if let Some(VersionedSignal::V2(MatchedSignalV2::Span(span))) =
            sample_match.signal.as_deref()
        {
            stats.add_span_type_to_coverage(&span.r#type);
        }
        self.attributes.run_live_check(
            live_checker,
            stats,
            Some(Rc::clone(&sample_match)),
            parent_signal,
        )?;
        // A span event and a span link match on their own, so they do not get
        // the span's match. They do get its resource and scope, which only the
        // span holds.
        let resource = self.resource.clone();
        let instrumentation_scope = self.instrumentation_scope.clone();
        for span_event in &mut self.span_events {
            span_event.resource.clone_from(&resource);
            span_event
                .instrumentation_scope
                .clone_from(&instrumentation_scope);
        }
        for span_link in &mut self.span_links {
            span_link.resource.clone_from(&resource);
            span_link
                .instrumentation_scope
                .clone_from(&instrumentation_scope);
        }
        self.span_events
            .run_live_check(live_checker, stats, None, parent_signal)?;
        self.span_links
            .run_live_check(live_checker, stats, None, parent_signal)?;
        Ok(())
    }
}

/// Represents a span event
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SampleSpanEvent {
    /// The name of the event
    pub name: String,
    /// The attributes of the event
    #[serde(default)]
    pub attributes: Vec<SampleAttribute>,
    /// Live check result
    pub live_check_result: Option<LiveCheckResult>,
    /// Event timestamp from the OTLP span in RFC3339 format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    /// Resource of the span this event belongs to (not serialized)
    #[serde(skip)]
    pub resource: Option<Rc<SampleResource>>,
    /// Instrumentation scope of the span this event belongs to (not serialized)
    #[serde(skip)]
    pub instrumentation_scope: Option<Rc<SampleInstrumentationScope>>,
}

impl Advisable for SampleSpanEvent {
    fn as_sample_ref(&self) -> SampleRef<'_> {
        SampleRef::SpanEvent(self)
    }

    fn entity_type(&self) -> &str {
        "span_event"
    }
}

impl LiveCheckRunner for SampleSpanEvent {
    fn run_live_check(
        &mut self,
        live_checker: &mut LiveChecker,
        stats: &mut LiveCheckStatistics,
        _parent: Option<Rc<SampleMatch>>,
        parent_signal: &Sample,
    ) -> Result<(), Error> {
        let sample_match = Rc::new(live_checker.match_for(self, None));
        live_checker.record_match(&sample_match);
        let mut result = self.run_advisors(
            live_checker,
            stats,
            Some(Rc::clone(&sample_match)),
            parent_signal,
        )?;
        sample_match.add_findings(
            &SampleRef::SpanEvent(self),
            &self.attributes,
            &mut result,
            live_checker,
            parent_signal,
        );
        self.live_check_result = Some(result);
        stats.maybe_add_live_check_result(self.live_check_result.as_ref());
        self.attributes
            .run_live_check(live_checker, stats, Some(sample_match), parent_signal)
    }
}

/// Represents a span link
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SampleSpanLink {
    /// The attributes of the link
    #[serde(default)]
    pub attributes: Vec<SampleAttribute>,
    /// Live check result
    pub live_check_result: Option<LiveCheckResult>,
    /// Linked trace ID from the OTLP span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    /// Linked span ID from the OTLP span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_id: Option<String>,
    /// Resource of the span this link belongs to (not serialized)
    #[serde(skip)]
    pub resource: Option<Rc<SampleResource>>,
    /// Instrumentation scope of the span this link belongs to (not serialized)
    #[serde(skip)]
    pub instrumentation_scope: Option<Rc<SampleInstrumentationScope>>,
}

impl Advisable for SampleSpanLink {
    fn as_sample_ref(&self) -> SampleRef<'_> {
        SampleRef::SpanLink(self)
    }

    fn entity_type(&self) -> &str {
        "span_link"
    }
}

impl LiveCheckRunner for SampleSpanLink {
    fn run_live_check(
        &mut self,
        live_checker: &mut LiveChecker,
        stats: &mut LiveCheckStatistics,
        _parent: Option<Rc<SampleMatch>>,
        parent_signal: &Sample,
    ) -> Result<(), Error> {
        let sample_match = Rc::new(live_checker.match_for(self, None));
        live_checker.record_match(&sample_match);
        let mut result = self.run_advisors(
            live_checker,
            stats,
            Some(Rc::clone(&sample_match)),
            parent_signal,
        )?;
        sample_match.add_findings(
            &SampleRef::SpanLink(self),
            &self.attributes,
            &mut result,
            live_checker,
            parent_signal,
        );
        self.live_check_result = Some(result);
        stats.maybe_add_live_check_result(self.live_check_result.as_ref());
        self.attributes
            .run_live_check(live_checker, stats, Some(sample_match), parent_signal)
    }
}

impl Matchable for SampleSpan {
    fn sample_type(&self) -> SampleType {
        SampleType::Span
    }

    fn bind(&self, context: &mut Context<'_, '_>) -> Result<(), SerializationError> {
        context.add_variable("name", &self.name)?;
        context.add_variable("kind", &self.kind)?;
        context.add_variable("type", &self.r#type)?;
        // OTLP treats a missing status as unset.
        context.add_variable("status", self.status.clone().unwrap_or_default())?;
        context.add_variable("attributes", attribute_map(self.attributes.iter()))?;
        bind_signal_context(
            self.resource.as_deref(),
            self.instrumentation_scope.as_deref(),
            context,
        )
    }
}

impl Matchable for SampleSpanEvent {
    fn sample_type(&self) -> SampleType {
        SampleType::SpanEvent
    }

    fn bind(&self, context: &mut Context<'_, '_>) -> Result<(), SerializationError> {
        context.add_variable("name", &self.name)?;
        context.add_variable("attributes", attribute_map(self.attributes.iter()))?;
        bind_signal_context(
            self.resource.as_deref(),
            self.instrumentation_scope.as_deref(),
            context,
        )
    }
}

impl Matchable for SampleSpanLink {
    fn sample_type(&self) -> SampleType {
        SampleType::SpanLink
    }

    fn bind(&self, context: &mut Context<'_, '_>) -> Result<(), SerializationError> {
        context.add_variable("attributes", attribute_map(self.attributes.iter()))?;
        bind_signal_context(
            self.resource.as_deref(),
            self.instrumentation_scope.as_deref(),
            context,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cel::evaluate;

    fn parse<T: serde::de::DeserializeOwned>(json: &str) -> T {
        serde_json::from_str(json).expect("the fixture parses")
    }

    #[test]
    fn a_span_binds_its_name_kind_status_and_attributes() {
        let span: SampleSpan = parse(include_str!("../fixtures/cel/span-status/span-error.json"));
        let when = r#"name == "checkout payment" && kind == "internal"
            && status.code == "error" && status.message.contains("declined")
            && attributes["error.type"] == "card_declined""#;
        assert!(evaluate(when, &span).expect("it evaluates"));
    }

    #[test]
    fn a_span_binds_its_type() {
        let mut span: SampleSpan = parse(include_str!(
            "../fixtures/cel/span-status/span-no-status.json"
        ));
        assert!(evaluate("type == null", &span).expect("it evaluates"));
        span.r#type = Some("myapp.checkout".to_owned());
        assert!(evaluate(r#"type == "myapp.checkout""#, &span).expect("it evaluates"));
    }

    #[test]
    fn a_span_with_no_status_is_unset() {
        let span: SampleSpan = parse(include_str!(
            "../fixtures/cel/span-status/span-no-status.json"
        ));
        let when = r#"status.code == "unset" && status.message == """#;
        assert!(evaluate(when, &span).expect("it evaluates"));
    }

    #[test]
    fn a_span_event_binds_its_name_and_attributes() {
        let event = SampleSpanEvent {
            name: "exception".to_owned(),
            attributes: vec![
                SampleAttribute::try_from("exception.type=Timeout").expect("it parses")
            ],
            live_check_result: None,
            timestamp: None,
            resource: None,
            instrumentation_scope: None,
        };
        let when = r#"name == "exception" && attributes["exception.type"] == "Timeout""#;
        assert!(evaluate(when, &event).expect("it evaluates"));
    }

    #[test]
    fn a_span_link_binds_its_attributes() {
        let link = SampleSpanLink {
            attributes: vec![
                SampleAttribute::try_from("myapp.link.kind=parent").expect("it parses")
            ],
            live_check_result: None,
            trace_id: None,
            span_id: None,
            resource: None,
            instrumentation_scope: None,
        };
        let when = r#"attributes["myapp.link.kind"] == "parent""#;
        assert!(evaluate(when, &link).expect("it evaluates"));
    }
}

#[cfg(test)]
pub(crate) mod span_fixture {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use weaver_forge::v2::{
        attribute::Attribute as V2Attribute,
        provenance::Provenance,
        registry::ForgeResolvedRegistry,
        span::{SpanAttribute, SpanRefinement},
    };
    use weaver_semconv::v2::{
        attribute::{
            AttributeType, BasicRequirementLevelSpec, EnumEntriesSpec, PrimitiveOrArrayTypeSpec,
            RequirementLevel, ValueSpec,
        },
        span::{SpanName, SpanNameTemplate},
        stability::Stability,
        CommonFields,
    };

    use super::SampleSpan;
    use crate::{
        advice::{Advisor, TypeAdvisor},
        live_checker::LiveChecker,
        matcher::fixture::{matcher_configs, registry as base_registry},
        sample_attribute::SampleAttribute,
        CumulativeStatistics, LiveCheckResult, LiveCheckRunner, LiveCheckStatistics, Sample,
        VersionedRegistry,
    };

    /// A refinement of `myapp.checkout` with its own name template.
    pub(crate) const EXPRESS: &str = "myapp.checkout.express";

    fn attribute(
        key: &str,
        r#type: AttributeType,
        level: BasicRequirementLevelSpec,
    ) -> SpanAttribute {
        SpanAttribute {
            base: V2Attribute {
                key: key.to_owned(),
                r#type,
                examples: None,
                common: CommonFields {
                    brief: String::new(),
                    note: None,
                    stability: Stability::Stable,
                    deprecated: None,
                    annotations: BTreeMap::new(),
                },
                provenance: Provenance::default(),
            },
            requirement_level: RequirementLevel::Basic(level),
            sampling_relevant: None,
        }
    }

    fn member(value: &str) -> EnumEntriesSpec {
        EnumEntriesSpec {
            id: value.to_owned(),
            value: ValueSpec::String(value.to_owned()),
            brief: None,
            note: None,
            stability: Stability::Stable,
            deprecated: None,
            annotations: None,
        }
    }

    pub(crate) fn name(templates: &[&str]) -> SpanName {
        SpanName {
            templates: templates
                .iter()
                .map(|template| SpanNameTemplate::parse(template).expect("the template parses"))
                .collect(),
            note: None,
        }
    }

    /// Two span types, `myapp.checkout` (internal) and `myapp.cart`
    /// (client), and a refinement of the checkout.
    ///
    /// The checkout is named `checkout {myapp.checkout.stage}`, else
    /// `checkout`. Its stage is an enum. The refinement is named
    /// `express {myapp.checkout.id}`. The cart has no name templates.
    pub(crate) fn registry() -> ForgeResolvedRegistry {
        let mut registry = base_registry();
        let checkout = registry
            .registry
            .spans
            .first_mut()
            .expect("the fixture has a span");
        checkout.name = name(&["checkout {myapp.checkout.stage}", "checkout"]);
        checkout.attributes = vec![
            attribute(
                "myapp.checkout.id",
                AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String),
                BasicRequirementLevelSpec::Required,
            ),
            attribute(
                "myapp.checkout.stage",
                AttributeType::Enum {
                    members: vec![member("payment"), member("confirm"), member("_OTHER")],
                },
                BasicRequirementLevelSpec::Recommended,
            ),
            attribute(
                "myapp.checkout.attempt",
                AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::Int),
                BasicRequirementLevelSpec::OptIn,
            ),
        ];
        let mut express = checkout.clone();
        express.name = name(&["express {myapp.checkout.id}"]);
        let mut cart = checkout.clone();
        cart.r#type = "myapp.cart".into();
        cart.kind = weaver_semconv::v2::span::SpanKindSpec::Client;
        cart.name = SpanName::default();
        cart.attributes = Vec::new();
        registry.registry.spans.push(cart);
        registry.refinements.spans.push(SpanRefinement {
            id: EXPRESS.into(),
            span: express,
        });
        registry
    }

    /// A span sample. `attributes` are `key=value` pairs.
    pub(crate) fn span(name: &str, span_type: Option<&str>, attributes: &[&str]) -> SampleSpan {
        let mut span: SampleSpan = serde_json::from_str(&format!(
            r#"{{"name": {}, "kind": "internal", "status": null}}"#,
            serde_json::Value::from(name)
        ))
        .expect("the span parses");
        span.r#type = span_type.map(str::to_owned);
        span.attributes = attributes
            .iter()
            .map(|attribute| SampleAttribute::try_from(*attribute).expect("it parses"))
            .collect();
        span
    }

    /// A live checker over [`registry`], with the type advisor and these
    /// matchers.
    pub(crate) fn live_checker(matchers: &str) -> LiveChecker {
        let advisors: Vec<Box<dyn Advisor>> = vec![Box::new(TypeAdvisor)];
        let mut live_checker = LiveChecker::new(
            Arc::new(VersionedRegistry::V2(Box::new(registry()))),
            advisors,
        );
        if !matchers.trim().is_empty() {
            live_checker
                .set_matchers(&matcher_configs(matchers))
                .expect("the matchers check out");
        }
        live_checker
    }

    /// Runs the live check on a span and returns its result and the
    /// statistics.
    pub(crate) fn check(
        span: &mut SampleSpan,
        matchers: &str,
    ) -> (LiveCheckResult, CumulativeStatistics) {
        let mut live_checker = live_checker(matchers);
        let mut stats =
            LiveCheckStatistics::Cumulative(CumulativeStatistics::new(&live_checker.registry));
        let parent = Sample::Span(span.clone());
        span.run_live_check(&mut live_checker, &mut stats, None, &parent)
            .expect("the check runs");
        stats.finalize(&live_checker);
        let LiveCheckStatistics::Cumulative(stats) = stats else {
            unreachable!("the statistics are cumulative");
        };
        (
            span.live_check_result.clone().expect("it has a result"),
            stats,
        )
    }

    /// The ids of the span's own findings.
    pub(crate) fn ids(result: &LiveCheckResult) -> Vec<String> {
        result
            .all_advice
            .iter()
            .map(|finding| finding.id.clone())
            .collect()
    }
}

#[cfg(test)]
mod resolution_tests {
    use std::sync::Arc;

    use weaver_checker::FindingLevel;

    use super::span_fixture::{check, ids, span, EXPRESS};
    use crate::{
        live_checker::LiveChecker, CumulativeStatistics, LiveCheckRunner, LiveCheckStatistics,
        Sample, VersionedRegistry, SPAN_TYPE_ADVICE_CONTEXT_KEY,
    };

    const EXPRESS_MATCHER: &str = r#"
[[live-check.matchers]]
id = "match.express"
sample_type = "span"
when = '"myapp.checkout.express" in attributes'
signal = "myapp.checkout.express"
"#;

    #[test]
    fn a_typed_span_resolves_its_definition_without_a_matcher() {
        let mut sample = span(
            "checkout payment",
            Some("myapp.checkout"),
            &["myapp.checkout.stage=payment"],
        );
        let (result, stats) = check(&mut sample, "");
        let match_info = result.match_info.clone().expect("it records its match");
        assert_eq!(match_info.signal.as_deref(), Some("myapp.checkout"));
        assert_eq!(match_info.signal_matcher, None);
        assert!(!match_info.unmatched);
        assert_eq!(
            ids(&result),
            [
                "required_attribute_not_present",
                "opt_in_attribute_not_present"
            ]
        );
        assert_eq!(stats.seen_registry_spans["myapp.checkout"], 1);
    }

    #[test]
    fn an_untyped_span_is_left_to_the_matchers() {
        let mut sample = span("checkout", None, &["myapp.checkout.id=a"]);
        let (result, stats) = check(&mut sample, "");
        let match_info = result.match_info.clone().expect("it records its match");
        assert_eq!(match_info.signal, None);
        assert!(ids(&result).is_empty(), "{:?}", ids(&result));
        assert_eq!(stats.seen_registry_spans["myapp.checkout"], 0);
    }

    #[test]
    fn empty_null_and_absent_json_span_types_are_untyped() {
        for json in [
            r#"{"name":"checkout","kind":"internal","type":""}"#,
            r#"{"name":"checkout","kind":"internal","type":null}"#,
            r#"{"name":"checkout","kind":"internal"}"#,
        ] {
            let mut sample = serde_json::from_str(json).expect("the span parses");
            let (result, stats) = check(&mut sample, "");
            assert!(ids(&result).is_empty(), "{json}");
            assert!(stats.seen_non_registry_spans.is_empty(), "{json}");
            assert_eq!(
                result.match_info.expect("it records its match").signal,
                None
            );
            assert!(crate::cel::evaluate("type == null", &sample).expect("it evaluates"));
            assert_eq!(
                Sample::Span(sample).signal_name().as_deref(),
                Some("checkout")
            );
        }
    }

    #[test]
    fn an_unknown_span_type_is_reported() {
        let mut sample = span("mystery", Some("myapp.mystery"), &[]);
        let (result, stats) = check(&mut sample, "");
        assert_eq!(ids(&result), ["missing_span"]);
        assert_eq!(stats.seen_non_registry_spans["myapp.mystery"], 1);
        let finding = &result.all_advice[0];
        assert_eq!(finding.level, FindingLevel::Violation);
        assert_eq!(
            finding.context.as_ref().expect("it has a context")[SPAN_TYPE_ADVICE_CONTEXT_KEY],
            "myapp.mystery"
        );
    }

    #[test]
    fn a_matcher_that_maps_an_unknown_type_raises_no_missing_span() {
        let mut sample = span("mystery", Some("myapp.mystery"), &[]);
        let (result, stats) = check(
            &mut sample,
            r#"
[[live-check.matchers]]
id = "match.mystery"
sample_type = "span"
when = 'type == "myapp.mystery"'
signal = "myapp.checkout"
"#,
        );
        assert!(!ids(&result).iter().any(|id| id == "missing_span"));
        assert!(stats.seen_non_registry_spans.is_empty());
        assert_eq!(stats.seen_registry_spans["myapp.checkout"], 1);
    }

    #[test]
    fn a_v1_registry_has_no_span_types_to_miss() {
        let registry = weaver_forge::v1::registry::ResolvedRegistry {
            registry_url: "TEST".to_owned(),
            groups: Vec::new(),
        };
        let mut live_checker = LiveChecker::new(
            Arc::new(VersionedRegistry::V1(Box::new(registry))),
            Vec::new(),
        );
        let mut stats =
            LiveCheckStatistics::Cumulative(CumulativeStatistics::new(&live_checker.registry));
        let mut sample = span("mystery", Some("myapp.mystery"), &[]);
        let parent = Sample::Span(sample.clone());
        sample
            .run_live_check(&mut live_checker, &mut stats, None, &parent)
            .expect("the check runs");
        let result = sample.live_check_result.expect("it has a result");
        assert!(ids(&result).is_empty(), "{:?}", ids(&result));
    }

    #[test]
    fn a_matcher_picks_a_refinement_of_the_typed_definition() {
        let mut sample = span(
            "express a",
            Some("myapp.checkout"),
            &["myapp.checkout.id=a", "myapp.checkout.express=true"],
        );
        let (result, stats) = check(&mut sample, EXPRESS_MATCHER);
        let match_info = result.match_info.clone().expect("it records its match");
        assert_eq!(match_info.signal.as_deref(), Some(EXPRESS));
        assert_eq!(match_info.signal_matcher.as_deref(), Some("match.express"));
        assert_eq!(stats.seen_registry_spans[EXPRESS], 1);
        assert_eq!(stats.seen_registry_spans["myapp.checkout"], 1);
    }
}

#[cfg(test)]
mod name_tests {
    use super::span_fixture::{check, ids, name, registry, span};
    use crate::{
        advice::type_advisor::expected_span_name, sample_attribute::SampleAttribute,
        ACTUAL_VALUE_ADVICE_CONTEXT_KEY, EXPECTED_VALUE_ADVICE_CONTEXT_KEY,
    };

    const EXPRESS_MATCHER: &str = r#"
[[live-check.matchers]]
id = "match.express"
sample_type = "span"
when = '"myapp.checkout.express" in attributes'
signal = "myapp.checkout.express"
"#;

    /// The name findings on a `myapp.checkout` span with these attributes,
    /// as `(expected, actual)`.
    fn mismatches(span_name: &str, attributes: &[&str], matchers: &str) -> Vec<(String, String)> {
        let mut sample = span(span_name, Some("myapp.checkout"), attributes);
        let (result, _) = check(&mut sample, matchers);
        result
            .all_advice
            .iter()
            .filter(|finding| finding.id == "span_name_mismatch")
            .map(|finding| {
                let context = finding.context.as_ref().expect("it has a context");
                (
                    context[EXPECTED_VALUE_ADVICE_CONTEXT_KEY]
                        .as_str()
                        .expect("a string")
                        .to_owned(),
                    context[ACTUAL_VALUE_ADVICE_CONTEXT_KEY]
                        .as_str()
                        .expect("a string")
                        .to_owned(),
                )
            })
            .collect()
    }

    fn mismatch(expected: &str, actual: &str) -> Vec<(String, String)> {
        vec![(expected.to_owned(), actual.to_owned())]
    }

    #[test]
    fn a_name_rendered_from_the_first_template_passes() {
        let found = mismatches(
            "checkout payment",
            &["myapp.checkout.id=a", "myapp.checkout.stage=payment"],
            "",
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_name_that_differs_from_the_first_applicable_template_is_reported() {
        let found = mismatches(
            "checkout",
            &["myapp.checkout.id=a", "myapp.checkout.stage=payment"],
            "",
        );
        assert_eq!(found, mismatch("checkout payment", "checkout"));
    }

    #[test]
    fn a_template_with_a_missing_attribute_is_skipped() {
        let found = mismatches("checkout", &["myapp.checkout.id=a"], "");
        assert!(found.is_empty(), "{found:?}");
        let found = mismatches("checkout now", &["myapp.checkout.id=a"], "");
        assert_eq!(found, mismatch("checkout", "checkout now"));
    }

    #[test]
    fn an_empty_value_does_not_satisfy_a_template() {
        let found = mismatches(
            "checkout",
            &["myapp.checkout.id=a", r#"myapp.checkout.stage="""#],
            "",
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn the_other_catch_all_does_not_satisfy_a_template() {
        let found = mismatches(
            "checkout",
            &["myapp.checkout.id=a", "myapp.checkout.stage=_OTHER"],
            "",
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_refinement_is_checked_against_its_own_templates() {
        let attributes = ["myapp.checkout.id=a", "myapp.checkout.express=true"];
        assert!(mismatches("express a", &attributes, EXPRESS_MATCHER).is_empty());
        assert_eq!(
            mismatches("checkout", &attributes, EXPRESS_MATCHER),
            mismatch("express a", "checkout")
        );
    }

    #[test]
    fn a_definition_without_templates_has_no_name_check() {
        let mut sample = span("anything", Some("myapp.cart"), &[]);
        sample.kind = weaver_semconv::v1::group::SpanKindSpec::Client;
        let (result, _) = check(&mut sample, "");
        assert!(ids(&result).is_empty(), "{:?}", ids(&result));
    }

    #[test]
    fn a_span_without_a_definition_has_no_name_check() {
        let mut sample = span("anything", None, &["myapp.checkout.stage=payment"]);
        let (result, _) = check(&mut sample, "");
        assert!(ids(&result).is_empty(), "{:?}", ids(&result));
    }

    #[test]
    fn numbers_and_bools_render_as_text() {
        let mut registry = registry();
        let checkout = &mut registry.registry.spans[0];
        checkout.name = name(&["{myapp.checkout.id} {myapp.checkout.attempt}"]);
        let attributes: Vec<SampleAttribute> =
            ["myapp.checkout.id=true", "myapp.checkout.attempt=3"]
                .iter()
                .map(|attribute| SampleAttribute::try_from(*attribute).expect("it parses"))
                .collect();
        let (expected, template) =
            expected_span_name(checkout, &attributes).expect("the template applies");
        assert_eq!(expected, "true 3");
        assert_eq!(template, "{myapp.checkout.id} {myapp.checkout.attempt}");
    }
}

#[cfg(test)]
mod status_tests {
    use std::sync::Arc;

    use super::{span_fixture::span, Status, StatusCode};
    use crate::{
        advice::RegoAdvisor, live_checker::LiveChecker, matcher::fixture::registry,
        CumulativeStatistics, LiveCheckRunner, LiveCheckStatistics, Sample, VersionedRegistry,
    };

    /// The findings of the default policies on an untyped span.
    fn findings(code: Option<StatusCode>, attributes: &[&str]) -> Vec<(String, serde_json::Value)> {
        let mut live_checker = LiveChecker::new(
            Arc::new(VersionedRegistry::V2(Box::new(registry()))),
            Vec::new(),
        );
        let rego =
            RegoAdvisor::new(&live_checker, &[], &None, &None).expect("the default policies load");
        live_checker.add_advisor(Box::new(rego));
        let mut sample = span("op", None, attributes);
        sample.status = code.map(|code| Status {
            code,
            message: String::new(),
        });
        let mut stats =
            LiveCheckStatistics::Cumulative(CumulativeStatistics::new(&live_checker.registry));
        let parent = Sample::Span(sample.clone());
        sample
            .run_live_check(&mut live_checker, &mut stats, None, &parent)
            .expect("the check runs");
        sample
            .live_check_result
            .expect("it has a result")
            .all_advice
            .into_iter()
            .map(|finding| (finding.id, finding.context.unwrap_or_default()))
            .collect()
    }

    fn ids(found: &[(String, serde_json::Value)]) -> Vec<&str> {
        let mut ids: Vec<&str> = found.iter().map(|(id, _)| id.as_str()).collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn a_span_with_status_ok_is_reported() {
        let found = findings(Some(StatusCode::Ok), &[]);
        assert_eq!(ids(&found), ["span_status_ok"]);
    }

    #[test]
    fn a_span_with_status_unset_is_fine() {
        for code in [None, Some(StatusCode::Unset)] {
            assert!(findings(code.clone(), &[]).is_empty(), "{code:?}");
        }
    }

    #[test]
    fn an_error_span_without_error_type_is_reported() {
        let found = findings(Some(StatusCode::Error), &[]);
        assert_eq!(ids(&found), ["error_type_status_mismatch"]);
        assert_eq!(found[0].1["attribute_key"], "error.type");
    }

    #[test]
    fn error_type_on_a_span_without_error_status_is_reported() {
        for (code, expected) in [
            (None, "unset"),
            (Some(StatusCode::Unset), "unset"),
            (Some(StatusCode::Ok), "ok"),
        ] {
            let found = findings(code, &["error.type=timeout"]);
            let (_, context) = found
                .iter()
                .find(|(id, _)| id == "error_type_status_mismatch")
                .unwrap_or_else(|| panic!("reported for {expected}: {found:?}"));
            assert_eq!(context["status_code"], expected);
            assert_eq!(context["attribute_key"], "error.type");
        }
    }

    #[test]
    fn error_type_on_a_span_with_error_status_is_fine() {
        let found = findings(Some(StatusCode::Error), &["error.type=timeout"]);
        assert!(ids(&found).is_empty(), "{found:?}");
    }
}

#[cfg(test)]
mod signal_name_tests {
    use super::span_fixture::{check, span};

    #[test]
    fn findings_on_a_typed_span_name_its_type() {
        let mut sample = span("checkout payment", Some("myapp.checkout"), &[]);
        let (result, _) = check(&mut sample, "");
        assert!(!result.all_advice.is_empty());
        for finding in &result.all_advice {
            assert_eq!(finding.signal_name.as_deref(), Some("myapp.checkout"));
        }
    }

    #[test]
    fn findings_on_an_untyped_span_name_the_span() {
        let mut sample = span("checkout payment", None, &["myapp.unknown=1"]);
        let (result, _) = check(
            &mut sample,
            r#"
[[live-check.matchers]]
id = "match.checkout"
sample_type = "span"
signal = "myapp.checkout"
"#,
        );
        assert!(!result.all_advice.is_empty());
        for finding in &result.all_advice {
            assert_eq!(finding.signal_name.as_deref(), Some("checkout payment"));
        }
    }
}
