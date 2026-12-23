// SPDX-License-Identifier: Apache-2.0

//! Version 2 of semantic convention schema.

use std::collections::{BTreeMap, BTreeSet, HashMap};
#[cfg(test)]
use std::convert::Infallible;
use std::fmt;
use std::mem;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use weaver_semconv::{
    schema_url::SchemaUrl, v2::attribute::AttributeType, v2::deprecated::Deprecated,
    v2::CommonFields, YamlValue,
};
use weaver_version::v2::{RegistryChanges, SchemaChanges, SchemaItemChange};

use crate::v2::{
    attribute::{Attribute, AttributeRef},
    catalog::AttributeCatalog,
    entity::Entity,
    refinements::Refinements,
    registry::Registry,
    span::Span,
    stats::Stats,
};

pub mod attribute;
pub mod attribute_group;
pub mod catalog;
pub mod entity;
pub mod event;
pub mod metric;
pub mod provenance;
pub mod refinements;
pub mod registry;
pub mod span;
pub mod stats;

/// Version string denoting V2 resolved schema.
pub const V2_RESOLVED_FILE_FORMAT: &str = "resolved/2.0";

/// A Resolved Telemetry Schema.
/// A Resolved Telemetry Schema is self-contained and doesn't contain any
/// external references to other schemas or semantic conventions.
#[derive(Serialize, Deserialize, Clone, Debug, JsonSchema)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct ResolvedTelemetrySchema {
    /// Version of the file structure.
    /// Always `"resolved/2.0"` in this version.
    #[schemars(extend("const" = "resolved/2.0"))]
    pub file_format: String,
    /// Schema URL that this file is published at.
    pub schema_url: SchemaUrl,
    /// Catalog of attributes. Note: this will include duplicates for the same key.
    pub attribute_catalog: Vec<Attribute>,
    /// The registry that this schema belongs to.
    pub registry: Registry,
    /// Refinements for the registry
    pub refinements: Refinements,
    /// Every registry this schema was built from, direct and transitive, sorted by
    /// schema URL. A `DependencyRef` is an index into this set.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub dependencies: BTreeSet<SchemaUrl>,
}

/// Identifies the schema item whose annotations are being transformed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AnnotationTarget<'a> {
    /// An attribute in the attribute catalog.
    Attribute(&'a str),
    /// An enum member of an attribute in the attribute catalog.
    EnumMember {
        /// Key of the owning attribute.
        attribute_key: &'a str,
        /// Identifier of the enum member.
        member_id: &'a str,
    },
    /// A public attribute group.
    AttributeGroup(&'a str),
    /// A span signal.
    Span(&'a str),
    /// A metric signal.
    Metric(&'a str),
    /// An event signal.
    Event(&'a str),
    /// An entity signal.
    Entity(&'a str),
    /// A span refinement.
    SpanRefinement(&'a str),
    /// A metric refinement.
    MetricRefinement(&'a str),
    /// An event refinement.
    EventRefinement(&'a str),
    /// An entity refinement.
    EntityRefinement(&'a str),
}

impl fmt::Display for AnnotationTarget<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Attribute(key) => write!(f, "attribute '{key}'"),
            Self::EnumMember {
                attribute_key,
                member_id,
            } => write!(
                f,
                "enum member '{member_id}' of attribute '{attribute_key}'"
            ),
            Self::AttributeGroup(id) => write!(f, "attribute group '{id}'"),
            Self::Span(ty) => write!(f, "span '{ty}'"),
            Self::Metric(name) => write!(f, "metric '{name}'"),
            Self::Event(name) => write!(f, "event '{name}'"),
            Self::Entity(ty) => write!(f, "entity '{ty}'"),
            Self::SpanRefinement(id) => write!(f, "span refinement '{id}'"),
            Self::MetricRefinement(id) => write!(f, "metric refinement '{id}'"),
            Self::EventRefinement(id) => write!(f, "event refinement '{id}'"),
            Self::EntityRefinement(id) => write!(f, "entity refinement '{id}'"),
        }
    }
}

impl ResolvedTelemetrySchema {
    /// Statistics about this schema.
    pub fn stats(&self) -> Stats {
        Stats {
            registry: self.registry.stats(&self.attribute_catalog),
            refinements: self.refinements.stats(),
        }
    }

    /// Applies `f` to every non-empty annotation map in this schema, normalizes empty enum
    /// member maps to `None`, and deduplicates the attribute catalog when any attribute or enum
    /// member annotations were visited.
    ///
    /// On error, earlier items remain mutated and catalog deduplication is skipped.
    pub fn transform_annotations<E, F>(&mut self, mut f: F) -> Result<(), E>
    where
        F: FnMut(AnnotationTarget<'_>, &mut BTreeMap<String, YamlValue>) -> Result<(), E>,
    {
        fn apply_if_non_empty<E, F>(
            target: AnnotationTarget<'_>,
            annotations: &mut BTreeMap<String, YamlValue>,
            f: &mut F,
        ) -> Result<bool, E>
        where
            F: FnMut(AnnotationTarget<'_>, &mut BTreeMap<String, YamlValue>) -> Result<(), E>,
        {
            if annotations.is_empty() {
                return Ok(false);
            }
            f(target, annotations)?;
            Ok(true)
        }

        let mut attr_annotations_visited = false;
        for attr in &mut self.attribute_catalog {
            attr_annotations_visited |= apply_if_non_empty(
                AnnotationTarget::Attribute(&attr.key),
                &mut attr.common.annotations,
                &mut f,
            )?;
            if let AttributeType::Enum { members } = &mut attr.r#type {
                for member in members {
                    if let Some(annotations) = &mut member.annotations {
                        attr_annotations_visited |= apply_if_non_empty(
                            AnnotationTarget::EnumMember {
                                attribute_key: &attr.key,
                                member_id: &member.id,
                            },
                            annotations,
                            &mut f,
                        )?;
                        if annotations.is_empty() {
                            member.annotations = None;
                        }
                    }
                }
            }
        }
        for ag in &mut self.registry.attribute_groups {
            _ = apply_if_non_empty(
                AnnotationTarget::AttributeGroup(&ag.id),
                &mut ag.common.annotations,
                &mut f,
            )?;
        }
        for span in &mut self.registry.spans {
            _ = apply_if_non_empty(
                AnnotationTarget::Span(&span.r#type),
                &mut span.common.annotations,
                &mut f,
            )?;
        }
        for metric in &mut self.registry.metrics {
            _ = apply_if_non_empty(
                AnnotationTarget::Metric(&metric.name),
                &mut metric.common.annotations,
                &mut f,
            )?;
        }
        for event in &mut self.registry.events {
            _ = apply_if_non_empty(
                AnnotationTarget::Event(&event.name),
                &mut event.common.annotations,
                &mut f,
            )?;
        }
        for entity in &mut self.registry.entities {
            _ = apply_if_non_empty(
                AnnotationTarget::Entity(&entity.r#type),
                &mut entity.common.annotations,
                &mut f,
            )?;
        }
        for sr in &mut self.refinements.spans {
            _ = apply_if_non_empty(
                AnnotationTarget::SpanRefinement(&sr.id),
                &mut sr.span.common.annotations,
                &mut f,
            )?;
        }
        for mr in &mut self.refinements.metrics {
            _ = apply_if_non_empty(
                AnnotationTarget::MetricRefinement(&mr.id),
                &mut mr.metric.common.annotations,
                &mut f,
            )?;
        }
        for er in &mut self.refinements.events {
            _ = apply_if_non_empty(
                AnnotationTarget::EventRefinement(&er.id),
                &mut er.event.common.annotations,
                &mut f,
            )?;
        }
        for enr in &mut self.refinements.entities {
            _ = apply_if_non_empty(
                AnnotationTarget::EntityRefinement(&enr.id),
                &mut enr.entity.common.annotations,
                &mut f,
            )?;
        }

        if attr_annotations_visited {
            self.deduplicate_attribute_catalog();
        }
        Ok(())
    }

    /// Removes all annotations from this schema and deduplicates the attribute catalog.
    #[cfg(test)]
    pub(crate) fn strip_annotations(&mut self) {
        let Ok(()) = self.transform_annotations::<Infallible, _>(|_, annotations| {
            annotations.clear();
            Ok(())
        });
    }

    /// Sorts and deduplicates `attribute_catalog`, remapping every `AttributeRef` if indices change.
    fn deduplicate_attribute_catalog(&mut self) {
        let old_len = self.attribute_catalog.len();
        if old_len <= 1 {
            return;
        }
        let mut indexed: Vec<(usize, Attribute)> = mem::take(&mut self.attribute_catalog)
            .into_iter()
            .enumerate()
            .collect();
        indexed.sort_by(|(_, a), (_, b)| a.cmp(b));

        let mut new_catalog = Vec::with_capacity(old_len);
        let mut remap = vec![0_u32; old_len];
        let mut indices_changed = false;

        for (old_idx, attr) in indexed {
            let new_idx = if new_catalog.last().is_some_and(|prev| prev == &attr) {
                u32::try_from(new_catalog.len() - 1).expect("attribute catalog exceeds u32::MAX")
            } else {
                let idx =
                    u32::try_from(new_catalog.len()).expect("attribute catalog exceeds u32::MAX");
                new_catalog.push(attr);
                idx
            };
            remap[old_idx] = new_idx;
            if old_idx != new_idx as usize {
                indices_changed = true;
            }
        }

        self.attribute_catalog = new_catalog;
        if !indices_changed {
            return;
        }

        for r in &mut self.registry.attributes {
            remap_attribute_ref(r, &remap);
        }
        self.registry.attributes.sort_by_key(|r| r.0);
        self.registry.attributes.dedup();

        for ag in &mut self.registry.attribute_groups {
            for attr_ref in &mut ag.attributes {
                remap_attribute_ref(&mut attr_ref.base, &remap);
            }
        }
        for span in &mut self.registry.spans {
            remap_span_attr_refs(span, &remap);
        }
        for metric in &mut self.registry.metrics {
            for attr_ref in &mut metric.attributes {
                remap_attribute_ref(&mut attr_ref.base, &remap);
            }
        }
        for event in &mut self.registry.events {
            for attr_ref in &mut event.attributes {
                remap_attribute_ref(&mut attr_ref.base, &remap);
            }
        }
        for entity in &mut self.registry.entities {
            remap_entity_attr_refs(entity, &remap);
        }
        for sr in &mut self.refinements.spans {
            remap_span_attr_refs(&mut sr.span, &remap);
        }
        for mr in &mut self.refinements.metrics {
            for attr_ref in &mut mr.metric.attributes {
                remap_attribute_ref(&mut attr_ref.base, &remap);
            }
        }
        for er in &mut self.refinements.events {
            for attr_ref in &mut er.event.attributes {
                remap_attribute_ref(&mut attr_ref.base, &remap);
            }
        }
        for enr in &mut self.refinements.entities {
            remap_entity_attr_refs(&mut enr.entity, &remap);
        }
    }

    /// Generate a diff between the current schema (must be the most recent one)
    /// and a baseline schema.
    #[must_use]
    pub fn diff(&self, baseline_schema: &ResolvedTelemetrySchema) -> SchemaChanges {
        SchemaChanges {
            head_schema_url: self.schema_url.clone(),
            baseline_schema_url: baseline_schema.schema_url.clone(),
            registry: self.registry_diff(baseline_schema),
        }
    }

    #[must_use]
    fn registry_diff(&self, baseline_schema: &ResolvedTelemetrySchema) -> RegistryChanges {
        RegistryChanges {
            attribute_changes: self.registry_attribute_diff(baseline_schema),
            attribute_group_changes: diff_signals(
                &self.registry.attribute_groups,
                &baseline_schema.registry.attribute_groups,
            ),
            entity_changes: diff_signals(
                &self.registry.entities,
                &baseline_schema.registry.entities,
            ),
            event_changes: diff_signals(&self.registry.events, &baseline_schema.registry.events),
            metric_changes: diff_signals(&self.registry.metrics, &baseline_schema.registry.metrics),
            span_changes: diff_signals(&self.registry.spans, &baseline_schema.registry.spans),
        }
    }

    #[must_use]
    fn registry_attribute_diff(
        &self,
        baseline_schema: &ResolvedTelemetrySchema,
    ) -> Vec<SchemaItemChange> {
        let latest_attributes = self.registry_attribute_map();
        let baseline_attributes = baseline_schema.registry_attribute_map();
        diff_signals_by_hash(&latest_attributes, &baseline_attributes)
    }

    /// Get the registry attributes of the resolved telemetry schema in a fast lookup map.
    fn registry_attribute_map(&self) -> HashMap<&str, &Attribute> {
        self.registry
            .attributes
            .iter()
            .filter_map(|r| self.attribute_catalog.attribute(r))
            .map(|a| (a.key.as_str(), a))
            .collect()
    }
}

fn remap_attribute_ref(r: &mut AttributeRef, remap: &[u32]) {
    if let Some(&new_idx) = remap.get(r.0 as usize) {
        r.0 = new_idx;
    }
}

fn remap_span_attr_refs(span: &mut Span, remap: &[u32]) {
    for attr_ref in &mut span.attributes {
        remap_attribute_ref(&mut attr_ref.base, remap);
    }
    for link in &mut span.links {
        for attr_ref in &mut link.attributes {
            remap_attribute_ref(&mut attr_ref.base, remap);
        }
    }
}

fn remap_entity_attr_refs(entity: &mut Entity, remap: &[u32]) {
    for attr_ref in &mut entity.identity {
        remap_attribute_ref(attr_ref, remap);
    }
    for attr_ref in &mut entity.description {
        remap_attribute_ref(&mut attr_ref.base, remap);
    }
}

/// A trait that defines a signal, used for performing "diff"
pub trait Signal {
    /// The id of the signal.
    fn id(&self) -> &str;
    /// The common fields for the signal.
    fn common(&self) -> &CommonFields;
}

/// Diffs signal registries.
#[must_use]
fn diff_signals<T: Signal>(latest: &[T], baseline: &[T]) -> Vec<SchemaItemChange> {
    let baseline_signals: HashMap<&str, &T> = baseline.iter().map(|s| (s.id(), s)).collect();
    let latest_signals: HashMap<&str, &T> = latest.iter().map(|s| (s.id(), s)).collect();
    diff_signals_by_hash(&latest_signals, &baseline_signals)
}

/// Finds the difference between two signal registries using a hash into the signal id.
fn diff_signals_by_hash<T: Signal>(
    latest: &HashMap<&str, &T>,
    baseline: &HashMap<&str, &T>,
) -> Vec<SchemaItemChange> {
    let mut changes: Vec<SchemaItemChange> = Vec::new();
    for (&signal_id, latest_signal) in latest.iter() {
        let baseline_signal = baseline.get(signal_id);
        if let Some(baseline_signal) = baseline_signal {
            if let Some(deprecated) = latest_signal.common().deprecated.as_ref() {
                if let Some(baseline_deprecated) = baseline_signal.common().deprecated.as_ref() {
                    if deprecated == baseline_deprecated {
                        continue;
                    }
                }

                match deprecated {
                    Deprecated::Renamed {
                        renamed_to: rename_to,
                        note,
                    } => {
                        changes.push(SchemaItemChange::Renamed {
                            old_name: signal_id.to_owned(),
                            new_name: rename_to.clone(),
                            note: note.clone(),
                        });
                    }
                    Deprecated::Obsoleted { note } => {
                        changes.push(SchemaItemChange::Obsoleted {
                            name: signal_id.to_owned(),
                            note: note.clone(),
                        });
                    }
                    Deprecated::Uncategorized { note } => {
                        changes.push(SchemaItemChange::Uncategorized {
                            name: signal_id.to_owned(),
                            note: note.clone(),
                        });
                    }
                }
            }
        } else {
            changes.push(SchemaItemChange::Added {
                name: signal_id.to_owned(),
            });
        }
    }
    for signal_name in baseline.keys() {
        if !latest.contains_key(signal_name) {
            changes.push(SchemaItemChange::Removed {
                name: (*signal_name).to_owned(),
            });
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v2::attribute::{Attribute as AttributeV2, AttributeRef};
    use crate::v2::entity::Entity;
    use crate::v2::event::Event;
    use crate::v2::metric::Metric;
    use weaver_semconv::v2::stability::Stability;

    #[test]
    fn no_diff() {
        let mut baseline = empty_v2_schema();
        baseline.attribute_catalog.push(AttributeV2 {
            key: "test.key".to_owned(),
            r#type: AttributeType::PrimitiveOrArray(
                weaver_semconv::v2::attribute::PrimitiveOrArrayTypeSpec::String,
            ),
            examples: None,
            common: CommonFields {
                brief: "test brief".to_owned(),
                note: Some("test note".to_owned()),
                stability: Stability::Stable,
                deprecated: None,
                annotations: Default::default(),
            },
            provenance: Default::default(),
        });
        baseline.registry.attributes.push(AttributeRef(0));
        let changes = baseline.diff(&baseline);
        assert!(changes.is_empty());
    }

    #[test]
    fn attribute_renamed_without_note_diff() {
        let attr = |key: &str, deprecated: Option<Deprecated>| AttributeV2 {
            key: key.to_owned(),
            r#type: AttributeType::PrimitiveOrArray(
                weaver_semconv::v2::attribute::PrimitiveOrArrayTypeSpec::String,
            ),
            examples: None,
            common: CommonFields {
                brief: "test brief".to_owned(),
                note: None,
                stability: Stability::Stable,
                deprecated,
                annotations: Default::default(),
            },
            provenance: Default::default(),
        };
        let mut baseline = empty_v2_schema();
        baseline.attribute_catalog.push(attr("test.key", None));
        baseline.registry.attributes.push(AttributeRef(0));
        let mut latest = empty_v2_schema();
        latest.attribute_catalog.push(attr(
            "test.key",
            Some(Deprecated::Renamed {
                renamed_to: "test.key.new".to_owned(),
                note: None,
            }),
        ));
        latest.registry.attributes.push(AttributeRef(0));

        let diff = latest.diff(&baseline);
        let [change] = diff.registry.attribute_changes.as_slice() else {
            panic!("Expected one change: {diff:?}");
        };
        assert_eq!(
            serde_json::to_value(change).unwrap(),
            serde_json::json!({
                "type": "renamed",
                "old_name": "test.key",
                "new_name": "test.key.new",
            })
        );
    }

    #[test]
    fn attribute_diff() {
        let mut baseline = empty_v2_schema();
        baseline.attribute_catalog.push(AttributeV2 {
            key: "test.key".to_owned(),
            r#type: AttributeType::PrimitiveOrArray(
                weaver_semconv::v2::attribute::PrimitiveOrArrayTypeSpec::String,
            ),
            examples: None,
            common: CommonFields {
                brief: "test brief".to_owned(),
                note: Some("test note".to_owned()),
                stability: Stability::Stable,
                deprecated: None,
                annotations: Default::default(),
            },
            provenance: Default::default(),
        });
        baseline.registry.attributes.push(AttributeRef(0));
        let mut latest = empty_v2_schema();
        latest.attribute_catalog.push(AttributeV2 {
            key: "test.key".to_owned(),
            r#type: AttributeType::PrimitiveOrArray(
                weaver_semconv::v2::attribute::PrimitiveOrArrayTypeSpec::String,
            ),
            examples: None,
            common: CommonFields {
                brief: "test brief".to_owned(),
                note: Some("test note".to_owned()),
                stability: Stability::Stable,
                deprecated: Some(Deprecated::Renamed {
                    renamed_to: "test.key.new".to_owned(),
                    note: Some("hated it".to_owned()),
                }),
                annotations: Default::default(),
            },
            provenance: Default::default(),
        });
        latest.attribute_catalog.push(AttributeV2 {
            key: "test.key.new".to_owned(),
            r#type: AttributeType::PrimitiveOrArray(
                weaver_semconv::v2::attribute::PrimitiveOrArrayTypeSpec::String,
            ),
            examples: None,
            common: CommonFields {
                brief: "test brief".to_owned(),
                note: Some("test note".to_owned()),
                stability: Stability::Stable,
                deprecated: None,
                annotations: Default::default(),
            },
            provenance: Default::default(),
        });
        latest.registry.attributes.push(AttributeRef(0));
        latest.registry.attributes.push(AttributeRef(1));
        let diff = latest.diff(&baseline);
        assert!(!diff.is_empty());
        for attr_change in diff.registry.attribute_changes.iter() {
            match attr_change {
                SchemaItemChange::Renamed {
                    old_name,
                    new_name,
                    note,
                } => {
                    assert_eq!(old_name, "test.key");
                    assert_eq!(new_name, "test.key.new");
                    assert_eq!(note.as_deref(), Some("hated it"));
                }
                SchemaItemChange::Added { name } => {
                    assert_eq!(name, "test.key.new");
                }
                c => panic!("Unexpected change type: {:?}", c),
            }
        }
    }

    #[test]
    fn v2_detect_metric_removed() {
        let mut baseline = empty_v2_schema();
        baseline.registry.metrics.push(Metric {
            requirement_level: None,
            name: "http".to_owned().into(),
            instrument: weaver_semconv::v2::metric::InstrumentSpec::UpDownCounter,
            unit: "s".to_owned(),
            attributes: vec![],
            entity_associations: vec![],
            common: CommonFields::default(),
            provenance: Default::default(),
        });
        let mut latest = empty_v2_schema();
        latest.registry.metrics.push(Metric {
            requirement_level: None,
            name: "http.renamed".to_owned().into(),
            instrument: weaver_semconv::v2::metric::InstrumentSpec::UpDownCounter,
            unit: "s".to_owned(),
            attributes: vec![],
            entity_associations: vec![],
            common: CommonFields::default(),
            provenance: Default::default(),
        });
        let diff = latest.diff(&baseline);
        assert!(!diff.is_empty());
        for change in diff.registry.metric_changes.iter() {
            match change {
                SchemaItemChange::Added { name } => {
                    assert_eq!(name, "http.renamed");
                }
                SchemaItemChange::Removed { name } => {
                    assert_eq!(name, "http");
                }
                c => panic!("Unexpected change type: {:?}", c),
            }
        }
    }

    #[test]
    fn v2_detect_entity_uncategorized_deprecation() {
        let mut baseline = empty_v2_schema();
        baseline.registry.entities.push(Entity {
            requirement_level: None,
            common: CommonFields::default(),
            r#type: "test.entity".to_owned().into(),
            identity: vec![],
            description: vec![],
            provenance: Default::default(),
        });
        let mut latest = empty_v2_schema();
        latest.registry.entities.push(Entity {
            requirement_level: None,
            common: CommonFields {
                deprecated: Some(Deprecated::Uncategorized {
                    note: "note".to_owned(),
                }),
                ..Default::default()
            },
            r#type: "test.entity".to_owned().into(),
            identity: vec![],
            description: vec![],
            provenance: Default::default(),
        });
        let diff = latest.diff(&baseline);
        assert!(!diff.is_empty());
        for change in diff.registry.entity_changes.iter() {
            match change {
                SchemaItemChange::Uncategorized { name, note } => {
                    assert_eq!(name, "test.entity");
                    assert_eq!(note, "note");
                }
                c => panic!("Unexpected change type: {:?}", c),
            }
        }
    }

    #[test]
    fn v2_detect_event_obsoleted() {
        let mut baseline = empty_v2_schema();
        baseline.registry.events.push(Event {
            requirement_level: None,
            common: CommonFields::default(),
            name: "test.event".to_owned().into(),
            attributes: vec![],
            entity_associations: vec![],
            provenance: Default::default(),
        });
        let mut latest = empty_v2_schema();
        latest.registry.events.push(Event {
            requirement_level: None,
            name: "test.event".to_owned().into(),
            attributes: vec![],
            entity_associations: vec![],
            common: CommonFields {
                deprecated: Some(Deprecated::Obsoleted {
                    note: "note".to_owned(),
                }),
                ..Default::default()
            },
            provenance: Default::default(),
        });
        let diff = latest.diff(&baseline);
        assert!(!diff.is_empty());
        for change in diff.registry.event_changes.iter() {
            match change {
                SchemaItemChange::Obsoleted { name, note } => {
                    assert_eq!(name, "test.event");
                    assert_eq!(note, "note");
                }
                c => panic!("Unexpected change type: {:?}", c),
            }
        }
    }

    #[test]
    fn v2_detect_span_and_attribute_group_diff() {
        let mut baseline = empty_v2_schema();
        baseline.registry.spans.push(Span {
            requirement_level: None,
            links: vec![],
            r#type: "http.client".to_owned().into(),
            kind: weaver_semconv::v2::span::SpanKindSpec::Client,
            name: weaver_semconv::v2::span::SpanName {
                note: Some("HTTP".to_owned()),
                ..Default::default()
            },
            attributes: vec![],
            entity_associations: vec![],
            common: CommonFields::default(),
            provenance: Default::default(),
        });
        baseline
            .registry
            .attribute_groups
            .push(attribute_group::AttributeGroup {
                id: "http.client.group".to_owned().into(),
                attributes: vec![],
                common: CommonFields::default(),
                provenance: Default::default(),
            });

        let mut latest = empty_v2_schema();
        latest.registry.spans.push(Span {
            requirement_level: None,
            links: vec![],
            r#type: "http.client".to_owned().into(),
            kind: weaver_semconv::v2::span::SpanKindSpec::Client,
            name: weaver_semconv::v2::span::SpanName {
                note: Some("HTTP".to_owned()),
                ..Default::default()
            },
            attributes: vec![],
            entity_associations: vec![],
            common: CommonFields {
                deprecated: Some(Deprecated::Renamed {
                    renamed_to: "http.client.v2".to_owned(),
                    note: Some("Use v2".to_owned()),
                }),
                ..Default::default()
            },
            provenance: Default::default(),
        });
        latest
            .registry
            .attribute_groups
            .push(attribute_group::AttributeGroup {
                id: "http.server.group".to_owned().into(),
                attributes: vec![],
                common: CommonFields::default(),
                provenance: Default::default(),
            });

        let diff = latest.diff(&baseline);
        assert!(!diff.is_empty());
        assert_eq!(diff.registry.span_changes.len(), 1);
        match &diff.registry.span_changes[0] {
            SchemaItemChange::Renamed {
                old_name,
                new_name,
                note,
            } => {
                assert_eq!(old_name, "http.client");
                assert_eq!(new_name, "http.client.v2");
                assert_eq!(note.as_deref(), Some("Use v2"));
            }
            c => panic!("Unexpected span change: {:?}", c),
        }

        // Attribute group changes: http.server.group added, http.client.group removed
        assert_eq!(diff.registry.attribute_group_changes.len(), 2);
    }

    #[test]
    fn v2_detect_unchanged_deprecation_skips_diff() {
        let mut baseline = empty_v2_schema();
        let dep = Some(Deprecated::Obsoleted {
            note: "same note".to_owned(),
        });
        baseline.registry.events.push(Event {
            requirement_level: None,
            name: "same.event".to_owned().into(),
            attributes: vec![],
            entity_associations: vec![],
            common: CommonFields {
                deprecated: dep.clone(),
                ..Default::default()
            },
            provenance: Default::default(),
        });
        let mut latest = empty_v2_schema();
        latest.registry.events.push(Event {
            requirement_level: None,
            name: "same.event".to_owned().into(),
            attributes: vec![],
            entity_associations: vec![],
            common: CommonFields {
                deprecated: dep,
                ..Default::default()
            },
            provenance: Default::default(),
        });
        let diff = latest.diff(&baseline);
        assert!(diff.registry.event_changes.is_empty());
    }

    #[test]
    fn v2_resolved_schema_stats() {
        use std::collections::BTreeMap;
        use weaver_semconv::v2::attribute::{
            AttributeType, BasicRequirementLevelSpec, EnumEntriesSpec, PrimitiveOrArrayTypeSpec,
            RequirementLevel, ValueSpec,
        };
        use weaver_semconv::v2::metric::InstrumentSpec;
        use weaver_semconv::v2::span::{SpanKindSpec, SpanName};

        let catalog = vec![
            AttributeV2 {
                key: "http.status_code".to_owned(),
                r#type: AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::Int),
                examples: None,
                common: CommonFields {
                    brief: "HTTP response status code".to_owned(),
                    note: None,
                    stability: Stability::Stable,
                    deprecated: None,
                    annotations: BTreeMap::new(),
                },
                provenance: Default::default(),
            },
            AttributeV2 {
                key: "http.request.method".to_owned(),
                r#type: AttributeType::Enum {
                    members: vec![
                        EnumEntriesSpec {
                            id: "GET".to_owned(),
                            value: ValueSpec::String("GET".to_owned()),
                            brief: None,
                            note: None,
                            stability: Stability::Development,
                            deprecated: None,
                            annotations: None,
                        },
                        EnumEntriesSpec {
                            id: "POST".to_owned(),
                            value: ValueSpec::String("POST".to_owned()),
                            brief: None,
                            note: None,
                            stability: Stability::Development,
                            deprecated: None,
                            annotations: None,
                        },
                        EnumEntriesSpec {
                            id: "DELETE".to_owned(),
                            value: ValueSpec::String("DELETE".to_owned()),
                            brief: None,
                            note: None,
                            stability: Stability::Development,
                            deprecated: None,
                            annotations: None,
                        },
                    ],
                },
                examples: None,
                common: CommonFields {
                    brief: "HTTP method".to_owned(),
                    note: None,
                    stability: Stability::Stable,
                    deprecated: None,
                    annotations: BTreeMap::new(),
                },
                provenance: Default::default(),
            },
            AttributeV2 {
                key: "network.peer.address".to_owned(),
                r#type: AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String),
                examples: None,
                common: CommonFields {
                    brief: "Peer address".to_owned(),
                    note: None,
                    stability: Stability::Alpha,
                    deprecated: None,
                    annotations: BTreeMap::new(),
                },
                provenance: Default::default(),
            },
            AttributeV2 {
                key: "k8s.pod.name".to_owned(),
                r#type: AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String),
                examples: None,
                common: CommonFields {
                    brief: "Pod name".to_owned(),
                    note: None,
                    stability: Stability::Beta,
                    deprecated: None,
                    annotations: BTreeMap::new(),
                },
                provenance: Default::default(),
            },
            AttributeV2 {
                key: "deprecated.old_metric_tag".to_owned(),
                r#type: AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::Boolean),
                examples: None,
                common: CommonFields {
                    brief: "Old tag".to_owned(),
                    note: Some("Use new tag".to_owned()),
                    stability: Stability::Development,
                    deprecated: Some(Deprecated::Obsoleted {
                        note: "Replaced".to_owned(),
                    }),
                    annotations: BTreeMap::new(),
                },
                provenance: Default::default(),
            },
        ];

        let schema = ResolvedTelemetrySchema {
            file_format: V2_RESOLVED_FILE_FORMAT.to_owned(),
            schema_url: "http://test/schemas/1.0"
                .try_into()
                .expect("Should be valid schema url"),
            attribute_catalog: catalog,
            registry: Registry {
                attributes: vec![
                    AttributeRef(0),
                    AttributeRef(1),
                    AttributeRef(2),
                    AttributeRef(3),
                    AttributeRef(4),
                ],
                spans: vec![
                    Span {
                        requirement_level: None,
                        links: vec![],
                        r#type: "http.server.request".to_owned().into(),
                        kind: SpanKindSpec::Server,
                        name: SpanName {
                            note: Some("HTTP server span".to_owned()),
                            ..Default::default()
                        },
                        attributes: vec![span::SpanAttributeRef {
                            base: AttributeRef(0),
                            requirement_level: RequirementLevel::Basic(
                                BasicRequirementLevelSpec::Required,
                            ),
                            sampling_relevant: Some(false),
                        }],
                        entity_associations: vec![],
                        common: CommonFields {
                            brief: "Server request span".to_owned(),
                            note: None,
                            stability: Stability::Stable,
                            deprecated: None,
                            annotations: BTreeMap::new(),
                        },
                        provenance: Default::default(),
                    },
                    Span {
                        requirement_level: None,
                        links: vec![],
                        r#type: "internal.processing".to_owned().into(),
                        kind: SpanKindSpec::Internal,
                        name: SpanName {
                            note: Some("Background processing".to_owned()),
                            ..Default::default()
                        },
                        attributes: vec![],
                        entity_associations: vec![],
                        common: CommonFields {
                            brief: "Internal background compute".to_owned(),
                            note: Some("Worker processing".to_owned()),
                            stability: Stability::Development,
                            deprecated: Some(Deprecated::Obsoleted {
                                note: "Deprecated worker".to_owned(),
                            }),
                            annotations: BTreeMap::new(),
                        },
                        provenance: Default::default(),
                    },
                ],
                metrics: vec![
                    Metric {
                        requirement_level: None,
                        name: "http.server.duration".to_owned().into(),
                        instrument: InstrumentSpec::Histogram,
                        unit: "ms".to_owned(),
                        attributes: vec![],
                        entity_associations: vec![],
                        common: CommonFields {
                            brief: "Server request duration".to_owned(),
                            note: None,
                            stability: Stability::Stable,
                            deprecated: None,
                            annotations: BTreeMap::new(),
                        },
                        provenance: Default::default(),
                    },
                    Metric {
                        requirement_level: None,
                        name: "system.memory.usage".to_owned().into(),
                        instrument: InstrumentSpec::Gauge,
                        unit: "By".to_owned(),
                        attributes: vec![],
                        entity_associations: vec![],
                        common: CommonFields {
                            brief: "Memory usage".to_owned(),
                            note: Some("RAM usage in bytes".to_owned()),
                            stability: Stability::Beta,
                            deprecated: None,
                            annotations: BTreeMap::new(),
                        },
                        provenance: Default::default(),
                    },
                    Metric {
                        requirement_level: None,
                        name: "rpc.client.requests".to_owned().into(),
                        instrument: InstrumentSpec::Counter,
                        unit: "{requests}".to_owned(),
                        attributes: vec![],
                        entity_associations: vec![],
                        common: CommonFields {
                            brief: "RPC requests".to_owned(),
                            note: None,
                            stability: Stability::Development,
                            deprecated: Some(Deprecated::Obsoleted {
                                note: "Use v2".to_owned(),
                            }),
                            annotations: BTreeMap::new(),
                        },
                        provenance: Default::default(),
                    },
                ],
                events: vec![
                    Event {
                        requirement_level: None,
                        name: "process.crash".to_owned().into(),
                        attributes: vec![],
                        entity_associations: vec![],
                        common: CommonFields {
                            brief: "Process crashed".to_owned(),
                            note: Some("Crash stacktrace included".to_owned()),
                            stability: Stability::Stable,
                            deprecated: None,
                            annotations: BTreeMap::new(),
                        },
                        provenance: Default::default(),
                    },
                    Event {
                        requirement_level: None,
                        name: "user.auth_fail".to_owned().into(),
                        attributes: vec![],
                        entity_associations: vec![],
                        common: CommonFields {
                            brief: "User auth failed".to_owned(),
                            note: None,
                            stability: Stability::Beta,
                            deprecated: Some(Deprecated::Obsoleted {
                                note: "Replaced with security event".to_owned(),
                            }),
                            annotations: BTreeMap::new(),
                        },
                        provenance: Default::default(),
                    },
                ],
                entities: vec![
                    Entity {
                        requirement_level: None,
                        r#type: "k8s.pod".to_owned().into(),
                        identity: vec![AttributeRef(3), AttributeRef(2)],
                        description: vec![],
                        common: CommonFields {
                            brief: "Kubernetes pod".to_owned(),
                            note: None,
                            stability: Stability::Stable,
                            deprecated: None,
                            annotations: BTreeMap::new(),
                        },
                        provenance: Default::default(),
                    },
                    Entity {
                        requirement_level: None,
                        r#type: "host".to_owned().into(),
                        identity: vec![AttributeRef(2)],
                        description: vec![],
                        common: CommonFields {
                            brief: "Host machine".to_owned(),
                            note: Some("Physical or VM host".to_owned()),
                            stability: Stability::Alpha,
                            deprecated: None,
                            annotations: BTreeMap::new(),
                        },
                        provenance: Default::default(),
                    },
                ],
                attribute_groups: vec![
                    attribute_group::AttributeGroup {
                        id: "http.client.headers".to_owned().into(),
                        attributes: vec![],
                        common: CommonFields::default(),
                        provenance: Default::default(),
                    },
                    attribute_group::AttributeGroup {
                        id: "network.connection".to_owned().into(),
                        attributes: vec![],
                        common: CommonFields::default(),
                        provenance: Default::default(),
                    },
                ],
            },
            refinements: Refinements {
                spans: vec![span::SpanRefinement {
                    id: "http.server.request".to_owned().into(),
                    span: Span {
                        requirement_level: None,
                        links: vec![],
                        r#type: "http.server.request".to_owned().into(),
                        kind: SpanKindSpec::Server,
                        name: SpanName {
                            note: Some("HTTP server span".to_owned()),
                            ..Default::default()
                        },
                        attributes: vec![],
                        entity_associations: vec![],
                        common: CommonFields::default(),
                        provenance: Default::default(),
                    },
                }],
                metrics: vec![],
                events: vec![],
                entities: vec![],
            },
            dependencies: BTreeSet::new(),
        };

        let stats = schema.stats();

        // Validate attribute statistics
        assert_eq!(stats.registry.attributes.attribute_count, 5);
        assert_eq!(
            stats
                .registry
                .attributes
                .attribute_type_breakdown
                .get("int"),
            Some(&1)
        );
        assert_eq!(
            stats
                .registry
                .attributes
                .attribute_type_breakdown
                .get("string"),
            Some(&2)
        );
        assert_eq!(
            stats
                .registry
                .attributes
                .attribute_type_breakdown
                .get("enum(card:003)"),
            Some(&1)
        );
        assert_eq!(
            stats
                .registry
                .attributes
                .attribute_type_breakdown
                .get("boolean"),
            Some(&1)
        );
        assert_eq!(
            stats
                .registry
                .attributes
                .stability_breakdown
                .get(&Stability::Stable),
            Some(&2)
        );
        assert_eq!(
            stats
                .registry
                .attributes
                .stability_breakdown
                .get(&Stability::Alpha),
            Some(&1)
        );
        assert_eq!(
            stats
                .registry
                .attributes
                .stability_breakdown
                .get(&Stability::Beta),
            Some(&1)
        );
        assert_eq!(
            stats
                .registry
                .attributes
                .stability_breakdown
                .get(&Stability::Development),
            Some(&1)
        );
        assert_eq!(stats.registry.attributes.deprecated_count, 1);

        // Validate span statistics
        assert_eq!(stats.registry.spans.common.count, 2);
        assert_eq!(
            stats
                .registry
                .spans
                .span_kind_breakdown
                .get(&SpanKindSpec::Server),
            Some(&1)
        );
        assert_eq!(
            stats
                .registry
                .spans
                .span_kind_breakdown
                .get(&SpanKindSpec::Internal),
            Some(&1)
        );
        assert_eq!(
            stats
                .registry
                .spans
                .common
                .stability_breakdown
                .get(&Stability::Stable),
            Some(&1)
        );
        assert_eq!(
            stats
                .registry
                .spans
                .common
                .stability_breakdown
                .get(&Stability::Development),
            Some(&1)
        );
        assert_eq!(stats.registry.spans.common.total_with_note, 1);
        assert_eq!(stats.registry.spans.common.deprecated_count, 1);

        // Validate metric statistics
        assert_eq!(stats.registry.metrics.common.count, 3);
        assert_eq!(
            stats
                .registry
                .metrics
                .instrument_breakdown
                .get(&InstrumentSpec::Histogram),
            Some(&1)
        );
        assert_eq!(
            stats
                .registry
                .metrics
                .instrument_breakdown
                .get(&InstrumentSpec::Gauge),
            Some(&1)
        );
        assert_eq!(
            stats
                .registry
                .metrics
                .instrument_breakdown
                .get(&InstrumentSpec::Counter),
            Some(&1)
        );
        assert_eq!(stats.registry.metrics.unit_breakdown.get("ms"), Some(&1));
        assert_eq!(stats.registry.metrics.unit_breakdown.get("By"), Some(&1));
        assert_eq!(
            stats.registry.metrics.unit_breakdown.get("{requests}"),
            Some(&1)
        );
        assert_eq!(stats.registry.metrics.metric_names.len(), 3);
        assert!(stats
            .registry
            .metrics
            .metric_names
            .contains("http.server.duration"));
        assert!(stats
            .registry
            .metrics
            .metric_names
            .contains("system.memory.usage"));
        assert!(stats
            .registry
            .metrics
            .metric_names
            .contains("rpc.client.requests"));
        assert_eq!(stats.registry.metrics.common.total_with_note, 1);
        assert_eq!(stats.registry.metrics.common.deprecated_count, 1);

        // Validate event statistics
        assert_eq!(stats.registry.events.common.count, 2);
        assert!(stats.registry.events.event_names.contains("process.crash"));
        assert!(stats.registry.events.event_names.contains("user.auth_fail"));
        assert_eq!(stats.registry.events.common.total_with_note, 1);
        assert_eq!(stats.registry.events.common.deprecated_count, 1);

        // Validate entity statistics
        assert_eq!(stats.registry.entities.common.count, 2);
        assert!(stats.registry.entities.entity_types.contains("k8s.pod"));
        assert!(stats.registry.entities.entity_types.contains("host"));
        assert_eq!(
            stats
                .registry
                .entities
                .entity_identity_length_distribution
                .get(&2),
            Some(&1)
        );
        assert_eq!(
            stats
                .registry
                .entities
                .entity_identity_length_distribution
                .get(&1),
            Some(&1)
        );
        assert_eq!(stats.registry.entities.common.total_with_note, 1);

        // Validate attribute group statistics
        assert_eq!(stats.registry.attribute_groups.common.count, 2);
    }

    fn empty_v2_schema() -> ResolvedTelemetrySchema {
        ResolvedTelemetrySchema {
            file_format: V2_RESOLVED_FILE_FORMAT.to_owned(),
            schema_url: "http://test/schemas/1.0"
                .try_into()
                .expect("Should be valid schema url"),
            attribute_catalog: vec![],
            registry: Registry {
                attributes: vec![],
                attribute_groups: vec![],
                spans: vec![],
                metrics: vec![],
                events: vec![],
                entities: vec![],
            },
            refinements: Refinements {
                spans: vec![],
                metrics: vec![],
                events: vec![],
                entities: vec![],
            },
            dependencies: BTreeSet::new(),
        }
    }

    fn sample_annotations(tag: &str) -> BTreeMap<String, YamlValue> {
        BTreeMap::from([(tag.to_owned(), YamlValue(serde_json::json!(true)))])
    }

    fn test_attr(
        key: &str,
        annotations: BTreeMap<String, YamlValue>,
        enum_annotations: Option<BTreeMap<String, YamlValue>>,
    ) -> AttributeV2 {
        use weaver_semconv::v2::attribute::{EnumEntriesSpec, ValueSpec};
        let r#type = AttributeType::Enum {
            members: vec![EnumEntriesSpec {
                id: "m1".to_owned(),
                value: ValueSpec::String("m1".to_owned()),
                brief: None,
                note: None,
                stability: Stability::Stable,
                deprecated: None,
                annotations: enum_annotations,
            }],
        };
        AttributeV2 {
            key: key.to_owned(),
            r#type,
            examples: None,
            common: CommonFields {
                brief: "brief".to_owned(),
                note: None,
                stability: Stability::Stable,
                deprecated: None,
                annotations,
            },
            provenance: Default::default(),
        }
    }

    #[test]
    fn strip_annotations_clears_all_schema_locations_and_preserves_other_fields() {
        use crate::v2::attribute_group::AttributeGroup;
        use crate::v2::entity::EntityRefinement;
        use crate::v2::event::EventRefinement;
        use crate::v2::metric::MetricRefinement;
        use crate::v2::span::SpanRefinement;
        use weaver_semconv::v2::metric::InstrumentSpec;
        use weaver_semconv::v2::span::{SpanKindSpec, SpanName};

        let make_common = |tag: &str| CommonFields {
            brief: format!("brief-{tag}"),
            note: Some(format!("note-{tag}")),
            stability: Stability::Stable,
            deprecated: None,
            annotations: sample_annotations(tag),
        };
        let make_span = |ty: &str, tag: &str| Span {
            requirement_level: None,
            links: vec![],
            r#type: ty.to_owned().into(),
            kind: SpanKindSpec::Client,
            name: SpanName {
                note: Some("name".to_owned()),
                ..Default::default()
            },
            attributes: vec![],
            entity_associations: vec![],
            common: make_common(tag),
            provenance: Default::default(),
        };
        let make_metric = |name: &str, tag: &str| Metric {
            requirement_level: None,
            name: name.to_owned().into(),
            instrument: InstrumentSpec::Counter,
            unit: "1".to_owned(),
            attributes: vec![],
            entity_associations: vec![],
            common: make_common(tag),
            provenance: Default::default(),
        };
        let make_event = |name: &str, tag: &str| Event {
            requirement_level: None,
            name: name.to_owned().into(),
            attributes: vec![],
            entity_associations: vec![],
            common: make_common(tag),
            provenance: Default::default(),
        };
        let make_entity = |ty: &str, tag: &str| Entity {
            requirement_level: None,
            r#type: ty.to_owned().into(),
            identity: vec![],
            description: vec![],
            common: make_common(tag),
            provenance: Default::default(),
        };

        let mut schema = empty_v2_schema();
        schema.attribute_catalog.push(test_attr(
            "attr.one",
            sample_annotations("attr"),
            Some(sample_annotations("enum")),
        ));
        schema.registry.attributes.push(AttributeRef(0));
        schema.registry.attribute_groups.push(AttributeGroup {
            id: "group.one".to_owned().into(),
            attributes: vec![],
            common: make_common("group"),
            provenance: Default::default(),
        });
        schema.registry.spans.push(make_span("span.one", "span"));
        schema
            .registry
            .metrics
            .push(make_metric("metric.one", "metric"));
        schema
            .registry
            .events
            .push(make_event("event.one", "event"));
        schema
            .registry
            .entities
            .push(make_entity("entity.one", "entity"));
        schema.refinements.spans.push(SpanRefinement {
            id: "span.ref".to_owned().into(),
            span: make_span("span.one", "span_ref"),
        });
        schema.refinements.metrics.push(MetricRefinement {
            id: "metric.ref".to_owned().into(),
            metric: make_metric("metric.one", "metric_ref"),
        });
        schema.refinements.events.push(EventRefinement {
            id: "event.ref".to_owned().into(),
            event: make_event("event.one", "event_ref"),
        });
        schema.refinements.entities.push(EntityRefinement {
            id: "entity.ref".to_owned().into(),
            entity: make_entity("entity.one", "entity_ref"),
        });

        schema.strip_annotations();

        let attr = &schema.attribute_catalog[0];
        assert!(attr.common.annotations.is_empty());
        assert_eq!(attr.common.brief, "brief");
        let AttributeType::Enum { members } = &attr.r#type else {
            panic!("expected enum attribute");
        };
        assert_eq!(members[0].annotations, None);
        assert!(schema.registry.attribute_groups[0]
            .common
            .annotations
            .is_empty());
        assert_eq!(
            schema.registry.attribute_groups[0].common.brief,
            "brief-group"
        );
        assert!(schema.registry.spans[0].common.annotations.is_empty());
        assert!(schema.registry.metrics[0].common.annotations.is_empty());
        assert!(schema.registry.events[0].common.annotations.is_empty());
        assert!(schema.registry.entities[0].common.annotations.is_empty());
        assert!(schema.refinements.spans[0]
            .span
            .common
            .annotations
            .is_empty());
        assert!(schema.refinements.metrics[0]
            .metric
            .common
            .annotations
            .is_empty());
        assert!(schema.refinements.events[0]
            .event
            .common
            .annotations
            .is_empty());
        assert!(schema.refinements.entities[0]
            .entity
            .common
            .annotations
            .is_empty());

        let json = serde_json::to_string(&schema).expect("serialize stripped schema");
        assert!(
            !json.contains("\"annotations\""),
            "unexpected annotations key in {json}"
        );
    }

    #[test]
    fn deduplicate_attribute_catalog_merges_entries_and_remaps_all_refs() {
        use crate::v2::attribute_group::{AttributeGroup, AttributeGroupAttributeRef};
        use crate::v2::entity::{EntityAttributeRef, EntityRefinement};
        use crate::v2::event::{EventAttributeRef, EventRefinement};
        use crate::v2::metric::{MetricAttributeRef, MetricRefinement};
        use crate::v2::span::{LinkAttributeRef, SpanAttributeRef, SpanLink, SpanRefinement};
        use weaver_semconv::v2::attribute::{BasicRequirementLevelSpec, RequirementLevel};
        use weaver_semconv::v2::metric::InstrumentSpec;
        use weaver_semconv::v2::span::{SpanKindSpec, SpanName};

        let req = RequirementLevel::Basic(BasicRequirementLevelSpec::Recommended);
        // Index 0 ("b") will merge with index 2 ("b"), and index 1 ("a") will move to index 0.
        let mut schema = empty_v2_schema();
        schema
            .attribute_catalog
            .push(test_attr("b", sample_annotations("x"), None));
        schema
            .attribute_catalog
            .push(test_attr("a", BTreeMap::new(), None));
        schema
            .attribute_catalog
            .push(test_attr("b", sample_annotations("y"), None));

        let make_span = |r0: u32, r1: u32, r2: u32| Span {
            requirement_level: None,
            links: vec![SpanLink {
                r#ref: "target".to_owned().into(),
                brief: None,
                note: None,
                attributes: vec![LinkAttributeRef {
                    base: AttributeRef(r2),
                    requirement_level: req.clone(),
                }],
            }],
            r#type: "s".to_owned().into(),
            kind: SpanKindSpec::Client,
            name: SpanName {
                note: Some("s".to_owned()),
                ..Default::default()
            },
            attributes: vec![
                SpanAttributeRef {
                    base: AttributeRef(r0),
                    requirement_level: req.clone(),
                    sampling_relevant: None,
                },
                SpanAttributeRef {
                    base: AttributeRef(r1),
                    requirement_level: req.clone(),
                    sampling_relevant: None,
                },
            ],
            entity_associations: vec![],
            common: CommonFields::default(),
            provenance: Default::default(),
        };
        let make_metric = |r: u32| Metric {
            requirement_level: None,
            name: "m".to_owned().into(),
            instrument: InstrumentSpec::Counter,
            unit: "1".to_owned(),
            attributes: vec![MetricAttributeRef {
                base: AttributeRef(r),
                requirement_level: req.clone(),
            }],
            entity_associations: vec![],
            common: CommonFields::default(),
            provenance: Default::default(),
        };
        let make_event = |r: u32| Event {
            requirement_level: None,
            name: "e".to_owned().into(),
            attributes: vec![EventAttributeRef {
                base: AttributeRef(r),
                requirement_level: req.clone(),
            }],
            entity_associations: vec![],
            common: CommonFields::default(),
            provenance: Default::default(),
        };
        let make_entity = |id_ref: u32, desc_ref: u32| Entity {
            requirement_level: None,
            r#type: "en".to_owned().into(),
            identity: vec![AttributeRef(id_ref)],
            description: vec![EntityAttributeRef {
                base: AttributeRef(desc_ref),
                requirement_level: req.clone(),
            }],
            common: CommonFields::default(),
            provenance: Default::default(),
        };

        schema.registry.attributes = vec![AttributeRef(0), AttributeRef(1), AttributeRef(2)];
        schema.registry.attribute_groups.push(AttributeGroup {
            id: "g".to_owned().into(),
            attributes: vec![
                AttributeGroupAttributeRef {
                    base: AttributeRef(2),
                    requirement_level: req.clone(),
                },
                AttributeGroupAttributeRef {
                    base: AttributeRef(1),
                    requirement_level: req.clone(),
                },
            ],
            common: CommonFields::default(),
            provenance: Default::default(),
        });
        schema.registry.spans.push(make_span(0, 1, 2));
        schema.registry.metrics.push(make_metric(2));
        schema.registry.events.push(make_event(0));
        schema.registry.entities.push(make_entity(2, 1));
        schema.refinements.spans.push(SpanRefinement {
            id: "sr".to_owned().into(),
            span: make_span(2, 0, 1),
        });
        schema.refinements.metrics.push(MetricRefinement {
            id: "mr".to_owned().into(),
            metric: make_metric(1),
        });
        schema.refinements.events.push(EventRefinement {
            id: "er".to_owned().into(),
            event: make_event(2),
        });
        schema.refinements.entities.push(EntityRefinement {
            id: "enr".to_owned().into(),
            entity: make_entity(1, 2),
        });

        schema.strip_annotations();

        let keys: Vec<&str> = schema
            .attribute_catalog
            .iter()
            .map(|a| a.key.as_str())
            .collect();
        assert_eq!(keys, vec!["a", "b"]);
        assert_eq!(
            schema.registry.attributes,
            vec![AttributeRef(0), AttributeRef(1)]
        );

        let key_at = |r: AttributeRef| schema.attribute_catalog[r.0 as usize].key.as_str();
        assert_eq!(
            key_at(schema.registry.attribute_groups[0].attributes[0].base),
            "b"
        );
        assert_eq!(
            key_at(schema.registry.attribute_groups[0].attributes[1].base),
            "a"
        );
        assert_eq!(key_at(schema.registry.spans[0].attributes[0].base), "b");
        assert_eq!(key_at(schema.registry.spans[0].attributes[1].base), "a");
        assert_eq!(
            key_at(schema.registry.spans[0].links[0].attributes[0].base),
            "b"
        );
        assert_eq!(key_at(schema.registry.metrics[0].attributes[0].base), "b");
        assert_eq!(key_at(schema.registry.events[0].attributes[0].base), "b");
        assert_eq!(key_at(schema.registry.entities[0].identity[0]), "b");
        assert_eq!(key_at(schema.registry.entities[0].description[0].base), "a");
        assert_eq!(
            key_at(schema.refinements.spans[0].span.attributes[0].base),
            "b"
        );
        assert_eq!(
            key_at(schema.refinements.spans[0].span.attributes[1].base),
            "b"
        );
        assert_eq!(
            key_at(schema.refinements.spans[0].span.links[0].attributes[0].base),
            "a"
        );
        assert_eq!(
            key_at(schema.refinements.metrics[0].metric.attributes[0].base),
            "a"
        );
        assert_eq!(
            key_at(schema.refinements.events[0].event.attributes[0].base),
            "b"
        );
        assert_eq!(
            key_at(schema.refinements.entities[0].entity.identity[0]),
            "a"
        );
        assert_eq!(
            key_at(schema.refinements.entities[0].entity.description[0].base),
            "b"
        );
    }

    #[test]
    fn transform_annotations_stops_on_error_and_normalizes_empty_enum_map() {
        let mut schema = empty_v2_schema();
        schema.attribute_catalog.push(test_attr(
            "enum.attr",
            BTreeMap::new(),
            Some(BTreeMap::new()),
        ));
        schema.attribute_catalog.push(test_attr(
            "fail.attr",
            BTreeMap::new(),
            Some(sample_annotations("keep")),
        ));

        let mut seen = Vec::new();
        let err = schema
            .transform_annotations(|target, _| {
                seen.push(target.to_string());
                Err::<(), String>("boom".to_owned())
            })
            .expect_err("expected error");

        assert_eq!(err, "boom");
        assert_eq!(seen, vec!["enum member 'm1' of attribute 'fail.attr'"]);
        let AttributeType::Enum { members } = &schema.attribute_catalog[0].r#type else {
            panic!("expected enum attribute");
        };
        assert_eq!(members[0].annotations, None);
    }
}
