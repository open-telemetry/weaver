//! A semantic convention registry.

use std::collections::{BTreeMap, HashMap, HashSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use weaver_semconv::v2::attribute::AttributeType;

use crate::v2::{
    attribute::AttributeRef,
    attribute_group::AttributeGroup,
    catalog::AttributeCatalog,
    entity::Entity,
    event::Event,
    metric::Metric,
    span::Span,
    stats::{
        AttributeGroupStats, AttributeStats, CommonSignalStats, EntityStats, EventStats,
        MetricStats, RegistryStats, SpanStats,
    },
};

/// A semantic convention registry.
///
/// The semantic convention is composed of definitions of
/// attributes, metrics, logs, etc. that will be sent over the wire (e.g. OTLP).
///
/// Note: The registry does not include signal refinements.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct Registry {
    /// Catalog of attributes definitions.
    pub attributes: Vec<AttributeRef>,

    /// Catalog of (public) attribute groups.
    pub attribute_groups: Vec<AttributeGroup>,

    /// A  list of span signal definitions.
    pub spans: Vec<Span>,

    /// A  list of metric signal definitions.
    pub metrics: Vec<Metric>,

    /// A  list of event signal definitions.
    pub events: Vec<Event>,

    /// A  list of entity signal definitions.
    pub entities: Vec<Entity>,
}

impl Registry {
    /// Returns the statistics for this registry.
    #[must_use]
    pub fn stats<T: AttributeCatalog>(&self, catalog: &T) -> RegistryStats {
        let attributes = {
            let mut attribute_type_breakdown = BTreeMap::new();
            let mut stability_breakdown = HashMap::new();
            let mut deprecated_count = 0;
            for attribute in self
                .attributes
                .iter()
                .filter_map(|ar| catalog.attribute(ar))
            {
                let attribute_type = if let AttributeType::Enum { members, .. } = &attribute.r#type
                {
                    format!("enum(card:{:03})", members.len())
                } else {
                    format!("{:#}", attribute.r#type)
                };
                if attribute.common.deprecated.is_some() {
                    deprecated_count += 1;
                }
                *attribute_type_breakdown
                    .entry(attribute_type)
                    .or_insert(0_usize) += 1;
                *stability_breakdown
                    .entry(attribute.common.stability.clone())
                    .or_default() += 1;
            }
            AttributeStats {
                attribute_count: self.attributes.len(),
                attribute_type_breakdown,
                stability_breakdown,
                deprecated_count,
            }
        };

        let metrics = {
            let mut stability_breakdown = HashMap::new();
            let mut deprecated_count = 0;
            let mut total_with_note = 0;
            let mut metric_names = HashSet::new();
            let mut instrument_breakdown = HashMap::new();
            let mut unit_breakdown = HashMap::new();
            for metric in &self.metrics {
                if metric.common.deprecated.is_some() {
                    deprecated_count += 1;
                }
                if metric
                    .common
                    .note
                    .as_ref()
                    .is_some_and(|note| !note.is_empty())
                {
                    total_with_note += 1;
                }
                let _ = metric_names.insert(metric.name.to_string());
                *instrument_breakdown.entry(metric.instrument).or_insert(0) += 1;
                *unit_breakdown.entry(metric.unit.clone()).or_insert(0) += 1;
                *stability_breakdown
                    .entry(metric.common.stability.clone())
                    .or_default() += 1;
            }

            MetricStats {
                common: CommonSignalStats {
                    count: self.metrics.len(),
                    stability_breakdown,
                    deprecated_count,
                    total_with_note,
                },
                metric_names,
                instrument_breakdown,
                unit_breakdown,
            }
        };

        let spans = {
            let mut span_kind_breakdown = HashMap::new();
            let mut stability_breakdown = HashMap::new();
            let mut deprecated_count = 0;
            let mut total_with_note = 0;
            for span in &self.spans {
                if span.common.deprecated.is_some() {
                    deprecated_count += 1;
                }
                if span
                    .common
                    .note
                    .as_ref()
                    .is_some_and(|note| !note.is_empty())
                {
                    total_with_note += 1;
                }
                *span_kind_breakdown.entry(span.kind).or_default() += 1;
                *stability_breakdown
                    .entry(span.common.stability.clone())
                    .or_default() += 1;
            }
            SpanStats {
                common: CommonSignalStats {
                    count: self.spans.len(),
                    stability_breakdown,
                    deprecated_count,
                    total_with_note,
                },
                span_kind_breakdown,
            }
        };

        let events = {
            let mut event_names = HashSet::new();
            let mut stability_breakdown = HashMap::new();
            let mut deprecated_count = 0;
            let mut total_with_note = 0;
            for event in &self.events {
                if event.common.deprecated.is_some() {
                    deprecated_count += 1;
                }
                if event
                    .common
                    .note
                    .as_ref()
                    .is_some_and(|note| !note.is_empty())
                {
                    total_with_note += 1;
                }
                let _ = event_names.insert(event.name.to_string());
                *stability_breakdown
                    .entry(event.common.stability.clone())
                    .or_default() += 1;
            }
            EventStats {
                common: CommonSignalStats {
                    count: self.events.len(),
                    stability_breakdown,
                    deprecated_count,
                    total_with_note,
                },
                event_names,
            }
        };

        let entities = {
            let mut entity_types = HashSet::new();
            let mut entity_identity_length_distribution = HashMap::new();
            let mut stability_breakdown = HashMap::new();
            let mut deprecated_count = 0;
            let mut total_with_note = 0;
            for entity in &self.entities {
                if entity.common.deprecated.is_some() {
                    deprecated_count += 1;
                }
                if entity
                    .common
                    .note
                    .as_ref()
                    .is_some_and(|note| !note.is_empty())
                {
                    total_with_note += 1;
                }
                *stability_breakdown
                    .entry(entity.common.stability.clone())
                    .or_default() += 1;
                let _ = entity_types.insert(entity.r#type.to_string());
                *entity_identity_length_distribution
                    .entry(entity.identity.len())
                    .or_insert(0) += 1;
            }
            EntityStats {
                common: CommonSignalStats {
                    count: self.entities.len(),
                    stability_breakdown,
                    deprecated_count,
                    total_with_note,
                },
                entity_types,
                entity_identity_length_distribution,
            }
        };

        let attribute_groups = {
            AttributeGroupStats {
                common: CommonSignalStats {
                    count: self.attribute_groups.len(),
                    stability_breakdown: HashMap::new(),
                    deprecated_count: 0,
                    total_with_note: 0,
                },
            }
        };
        RegistryStats {
            attributes,
            metrics,
            spans,
            events,
            entities,
            attribute_groups,
        }
    }
}

#[cfg(test)]
mod test {
    use weaver_semconv::v2::{
        attribute::PrimitiveOrArrayTypeSpec,
        metric::InstrumentSpec,
        span::{SpanKindSpec, SpanName},
        stability::Stability,
        CommonFields,
    };

    use crate::v2::attribute::Attribute;

    use super::*;

    #[test]
    fn test_stats() {
        let catalog = vec![
            Attribute {
                key: "key".to_owned(),
                r#type: AttributeType::PrimitiveOrArray(PrimitiveOrArrayTypeSpec::String),
                examples: None,
                common: CommonFields {
                    brief: "test".to_owned(),
                    note: None,
                    stability: Stability::Stable,
                    deprecated: None,
                    annotations: BTreeMap::new(),
                },
                provenance: Default::default(),
            },
            Attribute {
                key: "enum.key".to_owned(),
                r#type: AttributeType::Enum {
                    members: vec![weaver_semconv::v2::attribute::EnumEntriesSpec {
                        id: "member1".to_owned(),
                        value: weaver_semconv::v2::attribute::ValueSpec::String("m1".to_owned()),
                        brief: None,
                        note: None,
                        stability: Stability::Development,
                        deprecated: None,
                        annotations: None,
                    }],
                },
                examples: None,
                common: CommonFields {
                    brief: "enum test".to_owned(),
                    note: Some("enum note".to_owned()),
                    stability: Stability::Development,
                    deprecated: Some(weaver_semconv::v2::deprecated::Deprecated::Obsoleted {
                        note: "old".to_owned(),
                    }),
                    annotations: BTreeMap::new(),
                },
                provenance: Default::default(),
            },
        ];
        let registry = Registry {
            attribute_groups: vec![AttributeGroup {
                id: "test.group".to_owned().into(),
                attributes: vec![],
                common: CommonFields::default(),
                provenance: Default::default(),
            }],
            spans: vec![Span {
                requirement_level: None,
                r#type: "test.span".to_owned().into(),
                kind: SpanKindSpec::Client,
                name: SpanName {
                    note: Some("test".to_owned()),
                    ..Default::default()
                },
                attributes: vec![],
                entity_associations: vec![],
                links: vec![],
                common: CommonFields {
                    brief: "test".to_owned(),
                    note: Some("span note".to_owned()),
                    stability: Stability::Stable,
                    deprecated: Some(weaver_semconv::v2::deprecated::Deprecated::Obsoleted {
                        note: "old".to_owned(),
                    }),
                    annotations: BTreeMap::new(),
                },
                provenance: Default::default(),
            }],
            metrics: vec![Metric {
                advisory: Default::default(),
                requirement_level: None,
                name: "test.metric".to_owned().into(),
                instrument: InstrumentSpec::Counter,
                unit: "{tests}".to_owned(),
                attributes: vec![],
                entity_associations: vec![],
                common: CommonFields {
                    brief: "test".to_owned(),
                    note: Some("metric note".to_owned()),
                    stability: Stability::Stable,
                    deprecated: Some(weaver_semconv::v2::deprecated::Deprecated::Obsoleted {
                        note: "old".to_owned(),
                    }),
                    annotations: BTreeMap::new(),
                },
                provenance: Default::default(),
            }],
            events: vec![Event {
                requirement_level: None,
                name: "test.event".to_owned().into(),
                attributes: vec![],
                entity_associations: vec![],
                common: CommonFields {
                    brief: "event brief".to_owned(),
                    note: Some("event note".to_owned()),
                    stability: Stability::Stable,
                    deprecated: Some(weaver_semconv::v2::deprecated::Deprecated::Obsoleted {
                        note: "old".to_owned(),
                    }),
                    annotations: BTreeMap::new(),
                },
                provenance: Default::default(),
            }],
            entities: vec![Entity {
                requirement_level: None,
                r#type: "test.entity".to_owned().into(),
                identity: vec![AttributeRef(0)],
                description: vec![],
                common: CommonFields {
                    brief: "test".to_owned(),
                    note: Some("entity note".to_owned()),
                    stability: Stability::Stable,
                    deprecated: Some(weaver_semconv::v2::deprecated::Deprecated::Obsoleted {
                        note: "old".to_owned(),
                    }),
                    annotations: BTreeMap::new(),
                },
                provenance: Default::default(),
            }],
            attributes: vec![AttributeRef(0), AttributeRef(1)],
        };
        let stats = registry.stats(&catalog);
        assert_eq!(stats.attributes.attribute_count, 2);
        assert_eq!(
            stats.attributes.attribute_type_breakdown.get("string"),
            Some(&1)
        );
        assert_eq!(
            stats
                .attributes
                .attribute_type_breakdown
                .get("enum(card:001)"),
            Some(&1)
        );
        assert_eq!(stats.attributes.deprecated_count, 1);

        assert_eq!(stats.entities.common.count, 1);
        assert_eq!(stats.entities.entity_types.len(), 1);
        assert_eq!(stats.entities.common.total_with_note, 1);
        assert_eq!(stats.entities.common.deprecated_count, 1);
        assert_eq!(
            stats.entities.entity_identity_length_distribution.get(&1),
            Some(&1)
        );
        assert_eq!(
            stats.entities.entity_identity_length_distribution.get(&0),
            None
        );

        assert_eq!(stats.metrics.common.count, 1);
        assert_eq!(
            stats
                .metrics
                .common
                .stability_breakdown
                .get(&Stability::Stable),
            Some(&1)
        );
        assert_eq!(stats.metrics.common.deprecated_count, 1);
        assert_eq!(stats.metrics.common.total_with_note, 1);
        assert_eq!(stats.metrics.metric_names.len(), 1);
        assert_eq!(
            stats
                .metrics
                .instrument_breakdown
                .get(&InstrumentSpec::Counter),
            Some(&1)
        );
        assert_eq!(stats.metrics.unit_breakdown.get("{tests}"), Some(&1));

        assert_eq!(stats.spans.common.count, 1);
        assert_eq!(
            stats
                .spans
                .common
                .stability_breakdown
                .get(&Stability::Stable),
            Some(&1)
        );
        assert_eq!(stats.spans.common.deprecated_count, 1);
        assert_eq!(stats.spans.common.total_with_note, 1);
        assert_eq!(
            stats.spans.span_kind_breakdown.get(&SpanKindSpec::Client),
            Some(&1)
        );

        assert_eq!(stats.events.common.count, 1);
        assert_eq!(
            stats
                .events
                .common
                .stability_breakdown
                .get(&Stability::Stable),
            Some(&1)
        );
        assert_eq!(stats.events.common.deprecated_count, 1);
        assert_eq!(stats.events.common.total_with_note, 1);
        assert_eq!(stats.events.event_names.len(), 1);

        assert_eq!(stats.attribute_groups.common.count, 1);
    }

    #[test]
    fn test_stats_empty_registry() {
        // A registry with no signals of any kind must still produce zeroed stats
        // without panicking (e.g. no division-by-zero, empty breakdown maps).
        let catalog: Vec<Attribute> = vec![];
        let registry = Registry {
            attribute_groups: vec![],
            spans: vec![],
            metrics: vec![],
            events: vec![],
            entities: vec![],
            attributes: vec![],
        };
        let stats = registry.stats(&catalog);

        assert_eq!(stats.attributes.attribute_count, 0);
        assert!(stats.attributes.attribute_type_breakdown.is_empty());
        assert!(stats.attributes.stability_breakdown.is_empty());
        assert_eq!(stats.attributes.deprecated_count, 0);

        assert_eq!(stats.metrics.common.count, 0);
        assert_eq!(stats.metrics.common.deprecated_count, 0);
        assert_eq!(stats.metrics.common.total_with_note, 0);
        assert!(stats.metrics.common.stability_breakdown.is_empty());
        assert!(stats.metrics.metric_names.is_empty());
        assert!(stats.metrics.instrument_breakdown.is_empty());
        assert!(stats.metrics.unit_breakdown.is_empty());

        assert_eq!(stats.spans.common.count, 0);
        assert!(stats.spans.span_kind_breakdown.is_empty());

        assert_eq!(stats.events.common.count, 0);
        assert!(stats.events.event_names.is_empty());

        assert_eq!(stats.entities.common.count, 0);
        assert!(stats.entities.entity_types.is_empty());
        assert!(stats
            .entities
            .entity_identity_length_distribution
            .is_empty());

        assert_eq!(stats.attribute_groups.common.count, 0);
    }
}
