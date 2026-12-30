//! Metric related definitions structs.

use crate::v2::{
    attribute::AttributeRef, entity::EntityAssociation, provenance::Provenance, Signal,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use weaver_semconv::v2::Ignored;
use weaver_semconv::v2::{
    attribute::RequirementLevel,
    metric::{InstrumentSpec, MetricAdvisory},
    signal_id::SignalId,
    CommonFields,
};

/// The definition of a metric signal.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct Metric {
    /// The name of the metric.
    pub name: SignalId,
    /// The instrument type that should be used to record the metric. Note that
    /// the semantic conventions must be written using the names of the
    /// synchronous instrument types (counter, gauge, updowncounter and
    /// histogram).
    /// For more details: [Metrics semantic conventions - Instrument types](https://github.com/open-telemetry/opentelemetry-specification/tree/main/specification/metrics/semantic_conventions#instrument-types).
    pub instrument: InstrumentSpec,
    /// The unit in which the metric is measured, which should adhere to the
    /// [guidelines](https://github.com/open-telemetry/opentelemetry-specification/tree/main/specification/metrics/semantic_conventions#instrument-units).
    pub unit: String,
    /// Optional instrument advisory parameters.
    #[serde(
        default,
        deserialize_with = "MetricAdvisory::deserialize_non_null",
        skip_serializing_if = "MetricAdvisory::is_empty"
    )]
    pub advisory: MetricAdvisory,
    /// List of attributes that should be included on this metric.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attributes: Vec<MetricAttributeRef>,
    // TODO - Should Entity Associations be "strong" links?
    /// Which entities this metric should be associated with.
    ///
    /// The list is an implicit `one_of` (telemetry must satisfy at least one entry); each entry is an
    /// entity reference (a type plus its provenance) or a nested `one_of`/`all_of` expression.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub entity_associations: Vec<EntityAssociation>,

    /// Ignored, so schemas published before signal-level `requirement_level` was removed
    /// still load.
    #[serde(default, skip_serializing)]
    #[schemars(skip)]
    #[cfg_attr(feature = "openapi", schema(ignore))]
    pub requirement_level: Option<Ignored>,
    /// Common fields (like brief, note, annotations).
    #[serde(flatten)]
    pub common: CommonFields,

    /// The provenance of this metric.
    #[serde(default)]
    #[serde(skip_serializing_if = "Provenance::is_empty")]
    pub provenance: Provenance,
}

/// A special type of reference to attributes that remembers metric-specicific information.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct MetricAttributeRef {
    /// Reference, by index, to the attribute catalog.
    pub base: AttributeRef,
    /// Specifies if the attribute is mandatory. Can be "required",
    /// "conditionally_required", "recommended" or "opt_in". When omitted,
    /// the attribute is "recommended". When set to
    /// "conditionally_required", the string provided as `condition` MUST
    /// specify the conditions under which the attribute is required.
    ///
    /// Note: For attributes that are "recommended" or "opt-in" - not all metric source will
    /// create timeseries with these attributes, but for any given timeseries instance, the attributes that *were* present
    /// should *remain* present. That is - a metric timeseries cannot drop attributes during its lifetime.
    pub requirement_level: RequirementLevel,
}

/// A refinement of a metric signal, for use in code-gen or specific library application.
///
/// A refinement represents a "view" of a Metric that is highly optimised for a particular implementation.
/// e.g. for HTTP metrics, there may be a refinement that provides only the necessary information for dealing with Java's HTTP
/// client library, and drops optional or extraneous information from the underlying http metric.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, JsonSchema)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct MetricRefinement {
    /// The identity of the refinement.
    pub id: SignalId,

    // TODO - This is a lazy way of doing this.  We use `name` to refer
    // to the underlying metric definition, but override all fields here.
    // We probably should copy-paste all the "metric" attributes here
    // including the `ty`
    /// The definition of the metric refinement.
    #[serde(flatten)]
    pub metric: Metric,
}

impl Signal for Metric {
    fn id(&self) -> &str {
        &self.name
    }

    fn common(&self) -> &CommonFields {
        &self.common
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_metric_signal() {
        let metric = Metric {
            advisory: Default::default(),
            requirement_level: None,
            name: SignalId::from("http.server.duration"),
            instrument: InstrumentSpec::Histogram,
            unit: "ms".to_owned(),
            attributes: vec![],
            entity_associations: vec![],
            common: CommonFields {
                brief: "Server duration".to_owned(),
                note: None,
                stability: Default::default(),
                deprecated: None,
                annotations: Default::default(),
            },
            provenance: Default::default(),
        };

        assert_eq!(metric.id(), "http.server.duration");
        assert_eq!(metric.common().brief, "Server duration");
    }
}
