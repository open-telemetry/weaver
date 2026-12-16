// SPDX-License-Identifier: Apache-2.0

//! Version 2 semantic convention schema definitions.

use std::collections::{BTreeMap, HashSet};
use std::fmt::{self, Display, Formatter};

use globset::Glob;
use schemars::{schema_for, JsonSchema, Schema};
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};
use serde_json::json;

use weaver_common::result::WResult;

use crate::{
    v2::deprecated::Deprecated,
    v2::{
        attribute::AttributeDef, attribute::AttributeOrGroupRef, attribute::AttributeRef,
        attribute::RefinementAttributeOrGroupRef, attribute_group::AttributeGroup, entity::Entity,
        entity::EntityAttributeRefinement, entity::EntityRefinement, entity::IdentityAttributeRef,
        event::Event, event::EventRefinement, metric::Metric, metric::MetricRefinement,
        signal_id::SignalId, span::Span, span::SpanAttributeOrGroupRef, span::SpanRefinement,
        span::SpanRefinementAttributeOrGroupRef, stability::Stability,
    },
    Error, YamlValue,
};

pub mod attribute;
pub mod attribute_group;
pub mod deprecated;
pub mod entity;
pub mod entity_association;
pub mod event;
pub mod manifest;
pub mod metric;
pub mod signal_id;
pub mod signal_requirement_level;
pub mod span;
pub mod stability;

/// Common fields we want on all major components of semantic conventions.
#[derive(
    Serialize, Deserialize, Debug, Clone, JsonSchema, PartialEq, Hash, Eq, PartialOrd, Ord, Default,
)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct CommonFields {
    /// A brief description of the attribute or signal.
    pub brief: String,
    /// A more elaborate description of the attribute or signal.
    #[serde(default, skip_serializing_if = "is_empty_note")]
    #[schemars(with = "String")]
    pub note: Option<String>,
    /// Specifies the stability of the attribute or signal.
    pub stability: Stability,
    /// Specifies if the semantic convention is deprecated and why.
    /// See also stability.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<Deprecated>,
    /// Annotations for the attribute or signal.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub annotations: BTreeMap<String, YamlValue>,
}

/// Returns `true` when `note` is `None` or an empty string, used to skip serializing empty notes.
fn is_empty_note(note: &Option<String>) -> bool {
    note.as_ref().is_none_or(String::is_empty)
}

/// Represents a wildcard expression to import one or several groups defined in an imported
/// registry.
#[derive(Debug, Clone, JsonSchema, PartialEq, Eq)]
pub struct GroupWildcard(#[schemars(with = "String")] pub Glob);

impl Serialize for GroupWildcard {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.0.glob().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for GroupWildcard {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Glob::new(&s).map(GroupWildcard).map_err(de::Error::custom)
    }
}

impl Display for GroupWildcard {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.glob())
    }
}

/// Imports are used to reference groups defined in a dependent registry.
#[derive(Serialize, Deserialize, Debug, Clone, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Imports {
    /// A list of metric group metric_name wildcards.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metrics: Option<Vec<GroupWildcard>>,

    /// A list of event group name wildcards.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub events: Option<Vec<GroupWildcard>>,

    /// A list of entity group name wildcards.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entities: Option<Vec<GroupWildcard>>,

    /// A list of span group name wildcards.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spans: Option<Vec<GroupWildcard>>,

    /// A list of attribute_group group id wildcards.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attribute_groups: Option<Vec<GroupWildcard>>,
}

/// A semconv file is a collection of attributes, signals, groups,
/// and imports.
#[derive(Serialize, Deserialize, Debug, Clone, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SemConvSpecV2 {
    /// A collection of semantic conventions for attributes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) attributes: Vec<AttributeDef>,
    /// A collection of semantic conventions for Entity signals.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) entities: Vec<Entity>,
    /// A collection of semantic conventions for Event signals.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) events: Vec<Event>,
    /// A collection of semantic conventions for Metric signals.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) metrics: Vec<Metric>,
    /// A collection of semantic conventions for Span signals.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) spans: Vec<Span>,
    /// A collection of semantic conventions for AttributeGroups.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) attribute_groups: Vec<AttributeGroup>,

    /// A collection of semantic convention refinements for Entity signals.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) entity_refinements: Vec<EntityRefinement>,
    /// A collection of semantic convention refinements for Event signals.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) event_refinements: Vec<EventRefinement>,
    /// A collection of semantic convention refinements for Metric signals.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) metric_refinements: Vec<MetricRefinement>,
    /// A collection of semantic convention refinements for Span signals.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) span_refinements: Vec<SpanRefinement>,

    /// A list of imports referencing groups defined in a dependent registry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) imports: Option<Imports>,
}

impl SemConvSpecV2 {
    /// Creates a v2 semantic convention spec with the main signal sections.
    #[must_use]
    pub fn new(
        attributes: Vec<AttributeDef>,
        entities: Vec<Entity>,
        events: Vec<Event>,
        metrics: Vec<Metric>,
        spans: Vec<Span>,
    ) -> Self {
        Self {
            attributes,
            entities,
            events,
            metrics,
            spans,
            attribute_groups: vec![],
            entity_refinements: vec![],
            event_refinements: vec![],
            metric_refinements: vec![],
            span_refinements: vec![],
            imports: None,
        }
    }

    /// Accessor for attributes.
    #[must_use]
    pub fn attributes(&self) -> &[AttributeDef] {
        &self.attributes
    }

    /// Accessor for entities.
    #[must_use]
    pub fn entities(&self) -> &[Entity] {
        &self.entities
    }

    /// Accessor for events.
    #[must_use]
    pub fn events(&self) -> &[Event] {
        &self.events
    }

    /// Accessor for metrics.
    #[must_use]
    pub fn metrics(&self) -> &[Metric] {
        &self.metrics
    }

    /// Accessor for spans.
    #[must_use]
    pub fn spans(&self) -> &[Span] {
        &self.spans
    }

    /// Accessor for attribute groups.
    #[must_use]
    pub fn attribute_groups(&self) -> &[AttributeGroup] {
        &self.attribute_groups
    }

    /// Accessor for entity refinements.
    #[must_use]
    pub fn entity_refinements(&self) -> &[EntityRefinement] {
        &self.entity_refinements
    }

    /// Accessor for event refinements.
    #[must_use]
    pub fn event_refinements(&self) -> &[EventRefinement] {
        &self.event_refinements
    }

    /// Accessor for metric refinements.
    #[must_use]
    pub fn metric_refinements(&self) -> &[MetricRefinement] {
        &self.metric_refinements
    }

    /// Accessor for span refinements.
    #[must_use]
    pub fn span_refinements(&self) -> &[SpanRefinement] {
        &self.span_refinements
    }

    /// Accessor for imports.
    #[must_use]
    pub fn imports(&self) -> Option<&Imports> {
        self.imports.as_ref()
    }

    /// Returns the JSON schema for `SemConvSpecV2` including the injected `file_format` field.
    #[must_use]
    pub fn output_schema() -> Schema {
        let mut schema =
            serde_json::to_value(schema_for!(Self)).expect("Failed to serialize schema");
        if let Some(props) = schema.get_mut("properties").and_then(|p| p.as_object_mut()) {
            let _ = props.insert(
                "file_format".to_owned(),
                json!({
                    "description": "The file format version.",
                    "type": "string",
                    "const": "definition/2"
                }),
            );
        }
        serde_json::from_value(schema).expect("Failed to deserialize modified schema")
    }

    /// Validates invariants on the model.
    pub fn validate(self, provenance: &str) -> WResult<Self, Error> {
        let normalized_provenance = provenance.replace('\\', "/");
        let provenance = normalized_provenance.as_str();
        let mut errors: Vec<Error> = vec![];
        let mut fatal_errors: Vec<Error> = vec![];

        let mut check = |cond: bool, signal_type: &str, signal_name: String| {
            if cond {
                errors.push(Error::SignalMissingRequirementLevelWarning {
                    path_or_url: provenance.to_owned(),
                    signal_type: signal_type.to_owned(),
                    signal_name,
                });
            }
        };

        for m in &self.metrics {
            check(m.requirement_level.is_none(), "metric", m.name.to_string());
        }
        for s in &self.spans {
            check(s.requirement_level.is_none(), "span", s.r#type.to_string());
            if s.name.templates.is_empty() && s.name.note.is_none() {
                fatal_errors.push(Error::InvalidSignal {
                    path_or_url: provenance.to_owned(),
                    signal_type: "span".to_owned(),
                    signal_name: s.r#type.to_string(),
                    error: "Span must specify `templates` or a `note` for its name".to_owned(),
                });
            }
        }
        for r in &self.span_refinements {
            if let Some(name) = &r.name {
                if name.templates.is_empty() && name.note.is_none() {
                    fatal_errors.push(Error::InvalidSignal {
                        path_or_url: provenance.to_owned(),
                        signal_type: "span".to_owned(),
                        signal_name: r.id.to_string(),
                        error: "Span refinement must specify `templates` or a `note` when overriding name".to_owned(),
                    });
                }
            }
        }
        for e in &self.events {
            check(e.requirement_level.is_none(), "event", e.name.to_string());
        }
        for e in &self.entities {
            check(
                e.requirement_level.is_none(),
                "entity",
                e.r#type.to_string(),
            );
        }

        let mut check_identity_requirement_level =
            |identity: &[IdentityAttributeRef], signal_name: String| {
                for attr in identity {
                    if attr.requirement_level.is_some() {
                        errors.push(Error::InvalidSignalAttributeWarning {
                            path_or_url: provenance.to_owned(),
                            signal_type: "entity".to_owned(),
                            signal_name: signal_name.clone(),
                            attribute_key: attr.r#ref.clone(),
                            error: "Identity attributes are always required. Setting 'requirement_level' on an identity attribute is deprecated and has no effect.".to_owned(),
                        });
                    }
                }
            };
        for e in &self.entities {
            fatal_errors.extend(check_identity_overlap(
                &e.identity,
                e.description.iter(),
                &e.r#type,
                provenance,
            ));
            if e.identity.is_empty() {
                fatal_errors.push(Error::EntityMissingIdentity {
                    path_or_url: provenance.to_owned(),
                    signal_type: "entity".to_owned(),
                    signal_name: e.r#type.to_string(),
                });
            }
            check_identity_requirement_level(&e.identity, e.r#type.to_string());
        }
        for r in &self.entity_refinements {
            let description = r.description.iter().filter_map(|attr| match attr {
                EntityAttributeRefinement::Ref(attr) => Some(attr),
                EntityAttributeRefinement::Unref(_) => None,
            });
            fatal_errors.extend(check_identity_overlap(
                &r.identity,
                description,
                &r.id,
                provenance,
            ));
            check_identity_requirement_level(&r.identity, r.id.to_string());
        }

        for ag in &self.attribute_groups {
            let refs = ag.attributes().iter().filter_map(|a| match a {
                AttributeOrGroupRef::Attribute(r) => Some(r.r#ref.as_str()),
                AttributeOrGroupRef::Group(_) => None,
            });
            check_duplicate_inline_refs(
                refs,
                "attribute_group",
                &ag.id().to_string(),
                None,
                provenance,
                &mut fatal_errors,
            );
        }
        for m in &self.metrics {
            let refs = m.attributes.iter().filter_map(|a| match a {
                AttributeOrGroupRef::Attribute(r) => Some(r.r#ref.as_str()),
                AttributeOrGroupRef::Group(_) => None,
            });
            check_duplicate_inline_refs(
                refs,
                "metric",
                &m.name.to_string(),
                None,
                provenance,
                &mut fatal_errors,
            );
        }
        for s in &self.spans {
            let refs = s.attributes.iter().filter_map(|a| match a {
                SpanAttributeOrGroupRef::Attribute(r) => Some(r.base.r#ref.as_str()),
                SpanAttributeOrGroupRef::Group(_) => None,
            });
            check_duplicate_inline_refs(
                refs,
                "span",
                &s.r#type.to_string(),
                None,
                provenance,
                &mut fatal_errors,
            );
            for link in &s.links {
                check_duplicate_inline_refs(
                    link.attributes.iter().map(|a| a.base.r#ref.as_str()),
                    "span",
                    &s.r#type.to_string(),
                    Some(format!("link to '{}'", link.r#ref)),
                    provenance,
                    &mut fatal_errors,
                );
            }
        }
        for e in &self.events {
            let refs = e.attributes.iter().filter_map(|a| match a {
                AttributeOrGroupRef::Attribute(r) => Some(r.r#ref.as_str()),
                AttributeOrGroupRef::Group(_) => None,
            });
            check_duplicate_inline_refs(
                refs,
                "event",
                &e.name.to_string(),
                None,
                provenance,
                &mut fatal_errors,
            );
        }
        for e in &self.entities {
            let id_refs = e.identity.iter().map(|r| r.r#ref.as_str());
            check_duplicate_inline_refs(
                id_refs,
                "entity",
                &e.r#type.to_string(),
                Some("identity".to_owned()),
                provenance,
                &mut fatal_errors,
            );
            let desc_refs = e.description.iter().map(|r| r.r#ref.as_str());
            check_duplicate_inline_refs(
                desc_refs,
                "entity",
                &e.r#type.to_string(),
                Some("description".to_owned()),
                provenance,
                &mut fatal_errors,
            );
        }
        for mr in &self.metric_refinements {
            let refs = mr.attributes.iter().filter_map(|a| match a {
                RefinementAttributeOrGroupRef::Attribute(r) => Some(r.r#ref.as_str()),
                RefinementAttributeOrGroupRef::Group(_)
                | RefinementAttributeOrGroupRef::Unref(_) => None,
            });
            check_duplicate_inline_refs(
                refs,
                "metric",
                &mr.id.to_string(),
                None,
                provenance,
                &mut fatal_errors,
            );
        }
        for sr in &self.span_refinements {
            let refs = sr.attributes.iter().filter_map(|a| match a {
                SpanRefinementAttributeOrGroupRef::Attribute(r) => Some(r.base.r#ref.as_str()),
                SpanRefinementAttributeOrGroupRef::Group(_)
                | SpanRefinementAttributeOrGroupRef::Unref(_) => None,
            });
            check_duplicate_inline_refs(
                refs,
                "span",
                &sr.id.to_string(),
                None,
                provenance,
                &mut fatal_errors,
            );
        }
        for er in &self.event_refinements {
            let refs = er.attributes.iter().filter_map(|a| match a {
                RefinementAttributeOrGroupRef::Attribute(r) => Some(r.r#ref.as_str()),
                RefinementAttributeOrGroupRef::Group(_)
                | RefinementAttributeOrGroupRef::Unref(_) => None,
            });
            check_duplicate_inline_refs(
                refs,
                "event",
                &er.id.to_string(),
                None,
                provenance,
                &mut fatal_errors,
            );
        }
        for er in &self.entity_refinements {
            let id_refs = er.identity.iter().map(|r| r.r#ref.as_str());
            check_duplicate_inline_refs(
                id_refs,
                "entity",
                &er.id.to_string(),
                Some("identity".to_owned()),
                provenance,
                &mut fatal_errors,
            );
            let desc_refs = er.description.iter().filter_map(|a| match a {
                EntityAttributeRefinement::Ref(r) => Some(r.r#ref.as_str()),
                EntityAttributeRefinement::Unref(_) => None,
            });
            check_duplicate_inline_refs(
                desc_refs,
                "entity",
                &er.id.to_string(),
                Some("description".to_owned()),
                provenance,
                &mut fatal_errors,
            );
        }

        if !fatal_errors.is_empty() {
            return WResult::FatalErr(Error::CompoundError(fatal_errors));
        }
        WResult::with_non_fatal_errors(self, errors)
    }

    /// True if this specification holds no definitions.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.attributes.is_empty()
            && self.entities.is_empty()
            && self.events.is_empty()
            && self.metrics.is_empty()
            && self.spans.is_empty()
            && self.attribute_groups.is_empty()
            && self.entity_refinements.is_empty()
            && self.event_refinements.is_empty()
            && self.metric_refinements.is_empty()
            && self.span_refinements.is_empty()
    }
}

/// Returns errors for any attributes present in both `identity` and `description`.
fn check_identity_overlap<'a>(
    identity: &[IdentityAttributeRef],
    description: impl Iterator<Item = &'a AttributeRef>,
    signal_name: &SignalId,
    provenance: &str,
) -> Vec<Error> {
    description
        .filter(|attr| identity.iter().any(|i| i.r#ref == attr.r#ref))
        .map(|attr| Error::AttributeInIdentityAndDescription {
            path_or_url: provenance.to_owned(),
            signal_type: "entity".to_owned(),
            signal_name: signal_name.to_string(),
            attribute_key: attr.r#ref.clone(),
        })
        .collect()
}

/// Appends an [`Error::DuplicateAttributeRef`] to `fatal_errors` for each repeated attribute key in `refs`.
fn check_duplicate_inline_refs<'a>(
    refs: impl IntoIterator<Item = &'a str>,
    signal_type: &str,
    signal_name: &str,
    section: Option<String>,
    provenance: &str,
    fatal_errors: &mut Vec<Error>,
) {
    let mut seen = HashSet::new();
    for r in refs {
        if !seen.insert(r) {
            fatal_errors.push(Error::DuplicateAttributeRef {
                signal_type: signal_type.to_owned(),
                signal_name: signal_name.to_owned(),
                attribute_key: r.to_owned(),
                section: section.clone(),
                provenance: Some(provenance.to_owned()),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_common_fields_note_schema_is_optional_string() {
        let schema = serde_json::to_value(schemars::schema_for!(CommonFields)).unwrap();
        assert_eq!(schema["properties"]["note"]["type"], "string");
        assert!(!schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .any(|field| field == "note"));
    }

    #[test]
    fn test_common_fields_note_serialization() {
        for (note, expected) in [
            ("", None),
            ("note: \"\"", Some("")),
            ("note: Details.", Some("Details.")),
        ] {
            let yaml = format!("brief: Example.\nstability: development\n{note}\n");
            let common: CommonFields = serde_saphyr::from_str(&yaml).unwrap();
            assert_eq!(common.note.as_deref(), expected);
            let json = serde_json::to_value(&common).unwrap();
            let serialized_note = expected.filter(|note| !note.is_empty());
            assert_eq!(
                json.get("note").and_then(|value| value.as_str()),
                serialized_note
            );
            assert_eq!(json.get("note").is_some(), serialized_note.is_some());
        }
    }

    #[test]
    fn test_semconv_spec_v2_is_empty() {
        let empty_spec = SemConvSpecV2 {
            attributes: vec![],
            entities: vec![],
            events: vec![],
            metrics: vec![],
            spans: vec![],
            attribute_groups: vec![],
            entity_refinements: vec![],
            event_refinements: vec![],
            metric_refinements: vec![],
            span_refinements: vec![],
            imports: None,
        };
        assert!(empty_spec.is_empty());

        let non_empty_spec = SemConvSpecV2 {
            attributes: vec![AttributeDef {
                key: "test".to_owned(),
                r#type: attribute::AttributeType::PrimitiveOrArray(
                    attribute::PrimitiveOrArrayTypeSpec::String,
                ),
                examples: None,
                common: CommonFields {
                    brief: "test".to_owned(),
                    note: None,
                    stability: Stability::Stable,
                    deprecated: None,
                    annotations: Default::default(),
                },
            }],
            ..empty_spec.clone()
        };
        assert!(!non_empty_spec.is_empty());
    }

    #[test]
    fn test_output_schema_contains_file_format() {
        let schema = SemConvSpecV2::output_schema();
        let value = serde_json::to_value(&schema).expect("Failed to serialize schema");
        let file_format = value
            .get("properties")
            .and_then(|p| p.get("file_format"))
            .expect("Expected 'file_format' in schema properties");
        assert_eq!(
            file_format.get("const").and_then(|v| v.as_str()),
            Some("definition/2")
        );
    }

    #[test]
    fn test_group_wildcard_display() {
        let pattern = Glob::new("metric.http.server.*").expect("valid glob pattern");
        let wildcard = GroupWildcard(pattern);
        assert_eq!(format!("{wildcard}"), "metric.http.server.*");
    }

    #[test]
    fn test_semconv_spec_v2_constructor_and_accessors() {
        let spec = SemConvSpecV2 {
            attributes: vec![AttributeDef {
                key: "http.request.method".to_owned(),
                r#type: attribute::AttributeType::PrimitiveOrArray(
                    attribute::PrimitiveOrArrayTypeSpec::String,
                ),
                examples: None,
                common: CommonFields {
                    brief: "HTTP request method".to_owned(),
                    note: None,
                    stability: Stability::Stable,
                    deprecated: None,
                    annotations: Default::default(),
                },
            }],
            entities: vec![Entity {
                r#type: "service.instance".into(),
                identity: vec![],
                description: vec![],
                requirement_level: None,
                common: CommonFields {
                    brief: "Service instance entity".to_owned(),
                    note: None,
                    stability: Stability::Stable,
                    deprecated: None,
                    annotations: Default::default(),
                },
            }],
            events: vec![Event {
                name: "user.login".into(),
                attributes: vec![],
                entity_associations: vec![],
                requirement_level: None,
                common: CommonFields {
                    brief: "User login event".to_owned(),
                    note: None,
                    stability: Stability::Stable,
                    deprecated: None,
                    annotations: Default::default(),
                },
            }],
            metrics: vec![Metric {
                name: "http.server.request.duration".into(),
                instrument: metric::InstrumentSpec::Histogram,
                unit: "ms".to_owned(),
                attributes: vec![],
                entity_associations: vec![],
                requirement_level: None,
                common: CommonFields {
                    brief: "HTTP server request duration".to_owned(),
                    note: None,
                    stability: Stability::Stable,
                    deprecated: None,
                    annotations: Default::default(),
                },
            }],
            spans: vec![Span {
                r#type: "http.server".into(),
                kind: span::SpanKindSpec::Server,
                name: span::SpanName {
                    note: Some("HTTP GET".to_owned()),
                    ..Default::default()
                },
                attributes: vec![],
                entity_associations: vec![],
                links: vec![],
                requirement_level: None,
                common: CommonFields {
                    brief: "HTTP server span".to_owned(),
                    note: None,
                    stability: Stability::Stable,
                    deprecated: None,
                    annotations: Default::default(),
                },
            }],
            attribute_groups: vec![AttributeGroup::Public(
                attribute_group::PublicAttributeGroup {
                    id: "network.connection".into(),
                    attributes: vec![],
                    common: CommonFields {
                        brief: "Network connection attributes".to_owned(),
                        note: None,
                        stability: Stability::Stable,
                        deprecated: None,
                        annotations: Default::default(),
                    },
                },
            )],
            entity_refinements: vec![EntityRefinement {
                id: "custom.service.instance".into(),
                r#ref: "service.instance".into(),
                identity: vec![],
                description: vec![],
                brief: Some("Custom service instance refinement".to_owned()),
                note: None,
                stability: None,
                deprecated: None,
                annotations: Default::default(),
            }],
            event_refinements: vec![EventRefinement {
                id: "custom.user.login".into(),
                r#ref: "user.login".into(),
                attributes: vec![],
                entity_associations: None,
                brief: Some("Custom user login refinement".to_owned()),
                note: None,
                stability: None,
                deprecated: None,
                annotations: Default::default(),
            }],
            metric_refinements: vec![MetricRefinement {
                id: "custom.http.server.request.duration".into(),
                r#ref: "http.server.request.duration".into(),
                attributes: vec![],
                entity_associations: None,
                brief: Some("Custom metric refinement".to_owned()),
                note: None,
                stability: None,
                deprecated: None,
                annotations: Default::default(),
            }],
            span_refinements: vec![SpanRefinement {
                id: "custom.http.server".into(),
                r#ref: "http.server".into(),
                name: None,
                attributes: vec![],
                entity_associations: None,
                brief: Some("Custom span refinement".to_owned()),
                note: None,
                stability: None,
                deprecated: None,
                annotations: Default::default(),
            }],
            imports: Some(Imports {
                metrics: None,
                events: None,
                entities: None,
                spans: Some(vec![GroupWildcard(
                    Glob::new("rpc.client.*").expect("valid glob pattern"),
                )]),
                attribute_groups: None,
            }),
        };

        // Assert all 11 accessors return their exact, uniquely-identified and non-empty data
        assert_eq!(spec.attributes().len(), 1);
        assert_eq!(spec.attributes()[0].key, "http.request.method");

        assert_eq!(spec.entities().len(), 1);
        assert_eq!(&*spec.entities()[0].r#type, "service.instance");

        assert_eq!(spec.events().len(), 1);
        assert_eq!(&*spec.events()[0].name, "user.login");

        assert_eq!(spec.metrics().len(), 1);
        assert_eq!(&*spec.metrics()[0].name, "http.server.request.duration");

        assert_eq!(spec.spans().len(), 1);
        assert_eq!(&*spec.spans()[0].r#type, "http.server");

        assert_eq!(spec.attribute_groups().len(), 1);
        match &spec.attribute_groups()[0] {
            AttributeGroup::Public(g) => {
                assert_eq!(&*g.id, "network.connection");
            }
            AttributeGroup::Internal(g) => {
                assert_eq!(&*g.id, "network.connection");
            }
        }

        assert_eq!(spec.entity_refinements().len(), 1);
        assert_eq!(&*spec.entity_refinements()[0].id, "custom.service.instance");

        assert_eq!(spec.event_refinements().len(), 1);
        assert_eq!(&*spec.event_refinements()[0].id, "custom.user.login");

        assert_eq!(spec.metric_refinements().len(), 1);
        assert_eq!(
            &*spec.metric_refinements()[0].id,
            "custom.http.server.request.duration"
        );

        assert_eq!(spec.span_refinements().len(), 1);
        assert_eq!(&*spec.span_refinements()[0].id, "custom.http.server");

        let imports = spec.imports().expect("imports should be present");
        let imported_spans = imports
            .spans
            .as_ref()
            .expect("spans wildcard should be present");
        assert_eq!(imported_spans.len(), 1);
        assert_eq!(imported_spans[0].0.glob(), "rpc.client.*");

        assert!(!spec.is_empty());

        // Also test the SemConvSpecV2::new constructor correctly wires initial 5 signals
        let new_spec = SemConvSpecV2::new(
            spec.attributes.clone(),
            spec.entities.clone(),
            spec.events.clone(),
            spec.metrics.clone(),
            spec.spans.clone(),
        );
        assert_eq!(new_spec.attributes()[0].key, "http.request.method");
        assert_eq!(&*new_spec.entities()[0].r#type, "service.instance");
        assert_eq!(&*new_spec.events()[0].name, "user.login");
        assert_eq!(&*new_spec.metrics()[0].name, "http.server.request.duration");
        assert_eq!(&*new_spec.spans()[0].r#type, "http.server");
        assert!(new_spec.attribute_groups().is_empty());
        assert!(new_spec.imports().is_none());
    }

    #[test]
    fn test_validate_missing_requirement_level_warning() {
        let spec = SemConvSpecV2 {
            attributes: vec![],
            entities: vec![Entity {
                r#type: SignalId::from("k8s.pod"),
                identity: vec![IdentityAttributeRef {
                    r#ref: "k8s.pod.uid".to_owned(),
                    brief: None,
                    examples: None,
                    requirement_level: None,
                    note: None,
                    annotations: Default::default(),
                }],
                description: vec![],
                common: CommonFields {
                    brief: "Kubernetes pod".to_owned(),
                    note: None,
                    stability: Stability::Stable,
                    deprecated: None,
                    annotations: Default::default(),
                },
                requirement_level: None, // Triggers warning
            }],
            events: vec![],
            metrics: vec![],
            spans: vec![],
            attribute_groups: vec![],
            entity_refinements: vec![],
            event_refinements: vec![],
            metric_refinements: vec![],
            span_refinements: vec![],
            imports: None,
        };

        let result = spec.validate("test_prov");
        match result {
            WResult::OkWithNFEs(_, warnings) => {
                assert_eq!(warnings.len(), 1);
                assert!(matches!(
                    warnings[0],
                    Error::SignalMissingRequirementLevelWarning { .. }
                ));
            }
            _ => panic!("Expected OkWithNFEs"),
        }
    }

    #[test]
    fn test_validate_identity_requirement_level_warning() {
        use crate::v2::attribute::{BasicRequirementLevelSpec, RequirementLevel};
        use crate::v2::signal_requirement_level::SignalRequirementLevel;

        let spec = SemConvSpecV2 {
            attributes: vec![],
            entities: vec![Entity {
                r#type: SignalId::from("k8s.pod"),
                identity: vec![IdentityAttributeRef {
                    r#ref: "k8s.pod.uid".to_owned(),
                    brief: None,
                    examples: None,
                    requirement_level: Some(RequirementLevel::Basic(
                        BasicRequirementLevelSpec::Required,
                    )),
                    note: None,
                    annotations: Default::default(),
                }],
                description: vec![],
                common: CommonFields {
                    brief: "Kubernetes pod".to_owned(),
                    note: None,
                    stability: Stability::Stable,
                    deprecated: None,
                    annotations: Default::default(),
                },
                requirement_level: Some(SignalRequirementLevel::Recommended),
            }],
            events: vec![],
            metrics: vec![],
            spans: vec![],
            attribute_groups: vec![],
            entity_refinements: vec![EntityRefinement {
                id: SignalId::from("entity.k8s.pod.refined"),
                r#ref: SignalId::from("k8s.pod"),
                identity: vec![IdentityAttributeRef {
                    r#ref: "k8s.pod.uid".to_owned(),
                    brief: None,
                    examples: None,
                    requirement_level: Some(RequirementLevel::Basic(
                        BasicRequirementLevelSpec::Recommended,
                    )),
                    note: None,
                    annotations: Default::default(),
                }],
                description: vec![],
                brief: None,
                note: None,
                stability: None,
                deprecated: None,
                annotations: Default::default(),
            }],
            event_refinements: vec![],
            metric_refinements: vec![],
            span_refinements: vec![],
            imports: None,
        };

        let result = spec.validate("test_prov");
        match result {
            WResult::OkWithNFEs(_, warnings) => {
                assert_eq!(warnings.len(), 2);
                assert!(matches!(
                    &warnings[0],
                    Error::InvalidSignalAttributeWarning {
                        signal_type,
                        signal_name,
                        attribute_key,
                        ..
                    } if signal_type == "entity" && signal_name == "k8s.pod" && attribute_key == "k8s.pod.uid"
                ));
                assert!(matches!(
                    &warnings[1],
                    Error::InvalidSignalAttributeWarning {
                        signal_name,
                        attribute_key,
                        ..
                    } if signal_name == "entity.k8s.pod.refined" && attribute_key == "k8s.pod.uid"
                ));
            }
            _ => panic!("Expected OkWithNFEs"),
        }
    }

    #[test]
    fn test_validate_entity_missing_identity() {
        let spec = SemConvSpecV2 {
            attributes: vec![],
            entities: vec![Entity {
                r#type: SignalId::from("invalid.entity"),
                identity: vec![], // Missing identity -> fatal error
                description: vec![],
                common: CommonFields {
                    brief: "Invalid entity".to_owned(),
                    note: None,
                    stability: Stability::Stable,
                    deprecated: None,
                    annotations: Default::default(),
                },
                requirement_level: None,
            }],
            events: vec![],
            metrics: vec![],
            spans: vec![],
            attribute_groups: vec![],
            entity_refinements: vec![],
            event_refinements: vec![],
            metric_refinements: vec![],
            span_refinements: vec![],
            imports: None,
        };

        let result = spec.validate("test_prov");
        assert!(matches!(result, WResult::FatalErr(_)));
    }

    #[test]
    fn test_validate_identity_and_description_overlap() {
        let spec = SemConvSpecV2 {
            attributes: vec![],
            entities: vec![Entity {
                r#type: SignalId::from("overlap.entity"),
                identity: vec![IdentityAttributeRef {
                    r#ref: "shared.attr".to_owned(),
                    brief: None,
                    examples: None,
                    requirement_level: None,
                    note: None,
                    annotations: Default::default(),
                }],
                description: vec![AttributeRef {
                    r#ref: "shared.attr".to_owned(), // Duplicate in description
                    brief: None,
                    examples: None,
                    requirement_level: None,
                    note: None,
                    annotations: Default::default(),
                }],
                common: CommonFields {
                    brief: "Overlap entity".to_owned(),
                    note: None,
                    stability: Stability::Stable,
                    deprecated: None,
                    annotations: Default::default(),
                },
                requirement_level: None,
            }],
            events: vec![],
            metrics: vec![],
            spans: vec![],
            attribute_groups: vec![],
            entity_refinements: vec![],
            event_refinements: vec![],
            metric_refinements: vec![],
            span_refinements: vec![],
            imports: None,
        };

        let result = spec.validate("test_prov");
        assert!(matches!(result, WResult::FatalErr(_)));
    }

    #[test]
    fn test_validate_span_missing_templates_and_note() {
        use crate::v2::span::{Span, SpanKindSpec, SpanName};

        let spec = SemConvSpecV2 {
            attributes: vec![],
            entities: vec![],
            events: vec![],
            metrics: vec![],
            spans: vec![Span {
                r#type: "test.span".into(),
                kind: SpanKindSpec::Internal,
                name: SpanName {
                    templates: vec![],
                    note: None,
                },
                attributes: vec![],
                entity_associations: vec![],
                links: vec![],
                requirement_level: None,
                common: Default::default(),
            }],
            attribute_groups: vec![],
            entity_refinements: vec![],
            event_refinements: vec![],
            metric_refinements: vec![],
            span_refinements: vec![],
            imports: None,
        };

        let result = spec.validate("test_prov");
        let WResult::FatalErr(err) = result else {
            panic!("expected FatalErr");
        };
        let errs = match err {
            Error::CompoundError(errs) => errs,
            e => vec![e],
        };
        assert!(errs.iter().any(|e| matches!(
            e,
            Error::InvalidSignal { signal_type, signal_name, .. }
                if signal_type == "span" && signal_name == "test.span"
        )));
    }

    #[test]
    fn test_validate_span_refinement_missing_templates_and_note() {
        use crate::v2::span::SpanName;

        let spec = SemConvSpecV2 {
            span_refinements: vec![SpanRefinement {
                id: "test.refinement".into(),
                r#ref: "test.span".into(),
                name: Some(SpanName {
                    templates: vec![],
                    note: None,
                }),
                attributes: vec![],
                entity_associations: None,
                brief: None,
                note: None,
                stability: None,
                deprecated: None,
                annotations: Default::default(),
            }],
            ..SemConvSpecV2::new(vec![], vec![], vec![], vec![], vec![])
        };

        let result = spec.validate("test_prov");
        let WResult::FatalErr(err) = result else {
            panic!("expected FatalErr");
        };
        let errs = match err {
            Error::CompoundError(errs) => errs,
            e => vec![e],
        };
        assert!(errs.iter().any(|e| matches!(
            e,
            Error::InvalidSignal { signal_type, signal_name, .. }
                if signal_type == "span" && signal_name == "test.refinement"
        )));
    }

    #[test]
    fn test_validate_duplicate_inline_attribute_refs() {
        use crate::v2::attribute::AttributeRef;

        let duplicate_attr_ref = AttributeRef {
            r#ref: "duplicate.key".to_owned(),
            brief: None,
            examples: None,
            requirement_level: None,
            note: None,
            annotations: Default::default(),
        };

        let spec_metric = SemConvSpecV2 {
            metrics: vec![Metric {
                name: "test.metric".into(),
                instrument: metric::InstrumentSpec::Counter,
                unit: "1".into(),
                attributes: vec![
                    AttributeOrGroupRef::Attribute(duplicate_attr_ref.clone()),
                    AttributeOrGroupRef::Attribute(duplicate_attr_ref.clone()),
                ],
                entity_associations: vec![],
                requirement_level: None,
                common: Default::default(),
            }],
            ..SemConvSpecV2::new(vec![], vec![], vec![], vec![], vec![])
        };
        let res = spec_metric.validate("test_metric_prov");
        match res {
            WResult::FatalErr(Error::CompoundError(errs)) => {
                assert!(errs.iter().any(|e| matches!(
                    e,
                    Error::DuplicateAttributeRef { signal_type, signal_name, attribute_key, section: None, provenance }
                        if attribute_key == "duplicate.key"
                            && signal_type == "metric"
                            && signal_name == "test.metric"
                            && provenance.as_deref() == Some("test_metric_prov")
                )));
            }
            WResult::FatalErr(e) => panic!("Expected CompoundError, got: {e}"),
            WResult::Ok(_) | WResult::OkWithNFEs(..) => panic!("Expected FatalErr, got Ok"),
        }

        // The same key on different links is fine; only repeats within one link fail.
        let span: Span = serde_saphyr::from_str(
            r#"type: test.span
kind: consumer
name:
  note: test
brief: test
stability: stable
links:
  - ref: a.span
    attributes:
      - ref: duplicate.key
        requirement_level: required
      - ref: duplicate.key
        requirement_level: opt_in
  - ref: b.span
    attributes:
      - ref: duplicate.key
"#,
        )
        .expect("parse span");
        let spec_span = SemConvSpecV2 {
            spans: vec![span],
            ..SemConvSpecV2::new(vec![], vec![], vec![], vec![], vec![])
        };
        match spec_span.validate("test_span_prov") {
            WResult::FatalErr(Error::CompoundError(errs)) => {
                assert_eq!(errs.len(), 1);
                assert!(matches!(
                    &errs[0],
                    Error::DuplicateAttributeRef { signal_type, signal_name, attribute_key, section, .. }
                        if attribute_key == "duplicate.key" && signal_type == "span" && signal_name == "test.span"
                            && section.as_deref() == Some("link to 'a.span'")
                ));
            }
            WResult::FatalErr(e) => panic!("Expected CompoundError, got: {e}"),
            WResult::Ok(_) | WResult::OkWithNFEs(..) => panic!("Expected FatalErr, got Ok"),
        }

        let spec_ag = SemConvSpecV2 {
            attribute_groups: vec![AttributeGroup::Internal(
                attribute_group::InternalAttributeGroup {
                    id: "test.group".into(),
                    attributes: vec![
                        AttributeOrGroupRef::Attribute(duplicate_attr_ref.clone()),
                        AttributeOrGroupRef::Attribute(duplicate_attr_ref.clone()),
                    ],
                },
            )],
            ..SemConvSpecV2::new(vec![], vec![], vec![], vec![], vec![])
        };
        let res = spec_ag.validate("test_ag_prov");
        match res {
            WResult::FatalErr(Error::CompoundError(errs)) => {
                assert!(errs.iter().any(|e| matches!(
                    e,
                    Error::DuplicateAttributeRef { signal_type, signal_name, attribute_key, .. }
                        if attribute_key == "duplicate.key" && signal_type == "attribute_group" && signal_name == "test.group"
                )));
            }
            WResult::FatalErr(e) => panic!("Expected CompoundError, got: {e}"),
            WResult::Ok(_) | WResult::OkWithNFEs(..) => panic!("Expected FatalErr, got Ok"),
        }
    }
}

#[cfg(test)]
mod unref_tests;
