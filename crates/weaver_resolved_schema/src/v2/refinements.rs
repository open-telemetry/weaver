//! A semantic convention refinements.

use crate::v2::{
    entity::EntityRefinement, event::EventRefinement, metric::MetricRefinement,
    span::SpanRefinement, stats::RefinementStats,
};
use schemars::JsonSchema;
use serde::de::value::MapAccessDeserializer;
use serde::de::{DeserializeSeed, Error as _, IntoDeserializer, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::fmt;
use std::marker::PhantomData;
use weaver_semconv::v2::signal_id::SignalId;

/// Semantic convention refinements.
///
/// Refinements are a specialization of a signal that can be used to optimise documentation,
/// or code generation. A refinement will *always* match the conventions defined by the
/// signal it refines. Refinements cannot be inferred from signals over the wire (e.g. OTLP).
/// This is because any identifying feature of a refinement is used purely for codegen but has
/// no storage location in OTLP.
///
/// Note: Refinements will always include a "base" refinement for every signal definition.
///       For example, if a Metric signal named `my_metric` is defined, there will be
///       a metric refinement named `my_metric` as well.
///       This allows code generation to *only* interact with refinements, if desired, to
///       provide optimised methods for generating telemetry signals.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct Refinements {
    /// A list of span refinements.
    pub spans: Vec<SpanRefinement>,

    /// A list of metric refinements.
    pub metrics: Vec<MetricRefinement>,

    /// A list of event refinements.
    pub events: Vec<EventRefinement>,

    /// A list of entity refinements.
    #[serde(default)]
    pub entities: Vec<EntityRefinement>,
}

impl Refinements {
    /// Refinement statistics.
    #[must_use]
    pub fn stats(&self) -> RefinementStats {
        // TODO - implement.
        RefinementStats {}
    }
}

/// Deserializes a refinement: a map holding the refinement `id` next to the fields of the
/// signal it refines.
///
/// The refinement structs flatten their signal when serialized. Deriving `Deserialize` for
/// them would buffer every signal field before the signal reads it, and a buffered value
/// keeps the type the format guessed for it: YAML's plain `unit: 1` becomes an integer and
/// is refused where the signal expects a string. Here the signal reads its fields directly
/// from the map, as it does when it is not part of a refinement.
pub(crate) fn deserialize_refinement<'de, D, T>(
    deserializer: D,
    expecting: &'static str,
) -> Result<(SignalId, T), D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct RefinementVisitor<T> {
        expecting: &'static str,
        signal: PhantomData<T>,
    }

    impl<'de, T: Deserialize<'de>> Visitor<'de> for RefinementVisitor<T> {
        type Value = (SignalId, T);

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str(self.expecting)
        }

        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            let mut id = None;
            let signal = T::deserialize(MapAccessDeserializer::new(SignalFields {
                map,
                id: &mut id,
            }))?;
            let id = id.ok_or_else(|| A::Error::missing_field("id"))?;
            Ok((id, signal))
        }
    }

    /// The entries of a refinement map without `id`, which is set aside as it goes by.
    struct SignalFields<'a, A> {
        map: A,
        id: &'a mut Option<SignalId>,
    }

    impl<'de, A: MapAccess<'de>> MapAccess<'de> for SignalFields<'_, A> {
        type Error = A::Error;

        fn next_key_seed<K: DeserializeSeed<'de>>(
            &mut self,
            seed: K,
        ) -> Result<Option<K::Value>, Self::Error> {
            while let Some(key) = self.map.next_key::<String>()? {
                if key != "id" {
                    return seed.deserialize(key.into_deserializer()).map(Some);
                }
                if self.id.is_some() {
                    return Err(A::Error::duplicate_field("id"));
                }
                *self.id = Some(self.map.next_value()?);
            }
            Ok(None)
        }

        fn next_value_seed<V: DeserializeSeed<'de>>(
            &mut self,
            seed: V,
        ) -> Result<V::Value, Self::Error> {
            self.map.next_value_seed(seed)
        }
    }

    deserializer.deserialize_map(RefinementVisitor {
        expecting,
        signal: PhantomData,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use weaver_semconv::v2::CommonFields;

    #[test]
    fn test_refinements_serde() {
        let refinements = Refinements {
            spans: vec![SpanRefinement {
                id: "http.client.request".to_owned().into(),
                span: crate::v2::span::Span {
                    links: vec![],
                    r#type: "http.client".to_owned().into(),
                    kind: weaver_semconv::v2::span::SpanKindSpec::Client,
                    name: weaver_semconv::v2::span::SpanName {
                        note: Some("HTTP GET".to_owned()),
                        ..Default::default()
                    },
                    attributes: vec![],
                    entity_associations: vec![],
                    requirement_level: None,
                    common: CommonFields::default(),
                    provenance: Default::default(),
                },
            }],
            metrics: vec![MetricRefinement {
                id: "http.server.duration".to_owned().into(),
                metric: crate::v2::metric::Metric {
                    name: "http.server.duration".to_owned().into(),
                    instrument: weaver_semconv::v2::metric::InstrumentSpec::Histogram,
                    unit: "ms".to_owned(),
                    attributes: vec![],
                    entity_associations: vec![],
                    requirement_level: None,
                    common: CommonFields::default(),
                    provenance: Default::default(),
                },
            }],
            events: vec![EventRefinement {
                id: "exception".to_owned().into(),
                event: crate::v2::event::Event {
                    name: "exception".to_owned().into(),
                    attributes: vec![],
                    entity_associations: vec![],
                    requirement_level: None,
                    common: CommonFields::default(),
                    provenance: Default::default(),
                },
            }],
            entities: vec![EntityRefinement {
                id: "k8s.pod".to_owned().into(),
                entity: crate::v2::entity::Entity {
                    r#type: "k8s.pod".to_owned().into(),
                    identity: vec![],
                    description: vec![],
                    requirement_level: None,
                    common: CommonFields::default(),
                    provenance: Default::default(),
                },
            }],
        };
        let json = serde_json::to_string(&refinements).expect("Serialization should succeed");
        let deserialized: Refinements =
            serde_json::from_str(&json).expect("Deserialization should succeed");
        assert_eq!(refinements, deserialized);
        assert_eq!(refinements.spans.len(), 1);
        assert_eq!(refinements.metrics.len(), 1);
        assert_eq!(refinements.events.len(), 1);
        assert_eq!(refinements.entities.len(), 1);
    }

    // A refinement reads the fields of its signal as the signal itself does, so a plain YAML
    // scalar that looks like a number loads into a string field of either.
    #[test]
    fn test_refinement_loads_number_like_yaml_strings() {
        let metric = "name: 404\ninstrument: counter\nunit: 1\nbrief: b\nstability: stable\n";
        let signal: crate::v2::metric::Metric =
            serde_saphyr::from_str(metric).expect("the metric should load");
        let refinement: MetricRefinement = serde_saphyr::from_str(&format!("id: 200\n{metric}"))
            .expect("the metric refinement should load");
        assert_eq!(refinement.id, "200".to_owned().into());
        assert_eq!(refinement.metric.unit, "1");
        assert_eq!(refinement.metric, signal);

        // `id` is found wherever it is in the map.
        let refinement: MetricRefinement = serde_saphyr::from_str(&format!("{metric}id: 200\n"))
            .expect("the metric refinement should load");
        assert_eq!(refinement.id, "200".to_owned().into());
        assert_eq!(refinement.metric, signal);

        let span = "type: 1\nkind: client\nname:\n  note: 2\nbrief: b\nstability: stable\n";
        let signal: crate::v2::span::Span =
            serde_saphyr::from_str(span).expect("the span should load");
        let refinement: SpanRefinement = serde_saphyr::from_str(&format!("id: 3\n{span}"))
            .expect("the span refinement should load");
        assert_eq!(refinement.span.name.note, Some("2".to_owned()));
        assert_eq!(refinement.span, signal);

        let event = "name: 1\nbrief: b\nstability: stable\n";
        let signal: crate::v2::event::Event =
            serde_saphyr::from_str(event).expect("the event should load");
        let refinement: EventRefinement = serde_saphyr::from_str(&format!("id: 2\n{event}"))
            .expect("the event refinement should load");
        assert_eq!(refinement.event, signal);

        let entity = "type: 1\nidentity: []\nbrief: b\nstability: stable\n";
        let signal: crate::v2::entity::Entity =
            serde_saphyr::from_str(entity).expect("the entity should load");
        let refinement: EntityRefinement = serde_saphyr::from_str(&format!("id: 2\n{entity}"))
            .expect("the entity refinement should load");
        assert_eq!(refinement.entity, signal);
    }

    #[test]
    fn test_refinement_id_errors() {
        let metric = "name: m\ninstrument: counter\nunit: s\nbrief: b\nstability: stable\n";
        let missing = serde_saphyr::from_str::<MetricRefinement>(metric)
            .expect_err("a refinement without an id should not load");
        assert!(missing.to_string().contains("missing field `id`"));

        let json = r#"{"id":"a","id":"b","name":"m","instrument":"counter","unit":"s","brief":"b","stability":"stable"}"#;
        let duplicate = serde_json::from_str::<MetricRefinement>(json)
            .expect_err("a refinement with two ids should not load");
        assert!(duplicate.to_string().contains("duplicate field `id`"));

        let not_a_map = serde_json::from_str::<MetricRefinement>("[]")
            .expect_err("a refinement that is not a map should not load");
        assert!(not_a_map
            .to_string()
            .contains("expected a metric refinement"));

        let unknown =
            serde_saphyr::from_str::<MetricRefinement>(&format!("id: m\n{metric}other: 1\n"))
                .expect_err("a field the metric does not have should not load");
        assert!(unknown.to_string().contains("unknown field `other`"));
    }
}
