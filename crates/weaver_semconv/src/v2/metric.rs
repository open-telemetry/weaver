// SPDX-License-Identifier: Apache-2.0

//! The new way we want to define metrics going forward.

use crate::v2::Ignored;
use std::collections::BTreeMap;
use std::fmt::{Display, Formatter};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    v2::deprecated::Deprecated,
    v2::{
        attribute::{AttributeOrGroupRef, RefinementAttributeOrGroupRef},
        entity_association::EntityAssociation,
        signal_id::SignalId,
        stability::Stability,
        CommonFields,
    },
    YamlValue,
};

/// The type of the metric.
#[derive(
    Serialize, Deserialize, Debug, Clone, Eq, PartialEq, Hash, JsonSchema, PartialOrd, Ord, Copy,
)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum InstrumentSpec {
    /// An up-down counter metric.
    #[serde(rename = "updowncounter")]
    UpDownCounter,
    /// A counter metric.
    Counter,
    /// A gauge metric.
    Gauge,
    /// A histogram metric.
    Histogram,
}

impl Display for InstrumentSpec {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            InstrumentSpec::Counter => write!(f, "counter"),
            InstrumentSpec::Gauge => write!(f, "gauge"),
            InstrumentSpec::Histogram => write!(f, "histogram"),
            InstrumentSpec::UpDownCounter => write!(f, "updowncounter"),
        }
    }
}

/// Instrument advisory parameters from the OpenTelemetry Metrics API.
#[derive(Serialize, Deserialize, Debug, Clone, Default, JsonSchema, PartialEq)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct MetricAdvisory {
    /// Recommended explicit bucket boundaries for a histogram, in the metric's unit.
    /// The list must be non-empty, finite and strictly increasing.
    #[serde(
        default,
        deserialize_with = "deserialize_boundaries",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "Vec<f64>", length(min = 1))]
    pub explicit_bucket_boundaries: Option<Vec<f64>>,
}

// The YAML decoder coerces quoted numbers when asked for f64 directly.
// Decode the scalar types first so only numeric array items are accepted.
fn deserialize_boundaries<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<f64>>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    serde_json::from_value(value)
        .map(Some)
        .map_err(serde::de::Error::custom)
}

impl MetricAdvisory {
    /// Reject explicit null, which the YAML decoder otherwise treats as an empty object.
    pub fn deserialize_non_null<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Self, D::Error> {
        Option::<Self>::deserialize(deserializer)?
            .ok_or_else(|| serde::de::Error::custom("metric advisory cannot be null"))
    }

    /// Whether the metric has no instrument recommendations.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.explicit_bucket_boundaries.is_none()
    }
}

/// Defines a new metric.
#[derive(Serialize, Deserialize, Debug, Clone, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Metric {
    /// The name of the metric.
    pub name: SignalId,
    /// The instrument type that should be used to record the metric. Note that
    /// the semantic conventions must be written using the names of the
    /// synchronous instrument types (counter, gauge, updowncounter and
    /// histogram).
    /// For more details: [Metrics semantic conventions - Instrument types](https://github.com/open-telemetry/opentelemetry-specification/tree/main/specification/metrics/semantic_conventions#instrument-types).
    /// Note: This field is required if type is metric.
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
    /// List of attributes that belong to the semantic convention.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attributes: Vec<AttributeOrGroupRef>,
    /// Which resources this metric should be associated with.
    ///
    /// The list is an implicit `one_of` (telemetry must satisfy at least one entry); each entry is an
    /// entity reference or a nested `one_of`/`all_of` expression.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub entity_associations: Vec<EntityAssociation>,
    /// Deprecated: ignored. Signal-level `requirement_level` is no longer supported.
    #[serde(default, skip_serializing)]
    #[schemars(with = "Option<String>", extend("deprecated" = true))]
    pub requirement_level: Option<Ignored>,
    /// Common fields (like brief, note, annotations).
    #[serde(flatten)]
    pub common: CommonFields,
}

/// A refinement of an existing metric.
#[derive(Serialize, Deserialize, Debug, Clone, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MetricRefinement {
    /// The ID of the refinement.
    pub id: SignalId,
    /// The name of the metric being refined.
    pub r#ref: SignalId,
    /// Instrument advisory overrides. Omitted parameters are inherited from the parent.
    #[serde(
        default,
        deserialize_with = "MetricAdvisory::deserialize_non_null",
        skip_serializing_if = "MetricAdvisory::is_empty"
    )]
    pub advisory: MetricAdvisory,
    /// Attribute and group references, overrides, or inherited attribute removals.
    #[serde(default)]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attributes: Vec<RefinementAttributeOrGroupRef>,
    /// Which resources this metric should be associated with.
    ///
    /// When `None` (omitted), inherits the parent metric's entity associations.
    /// When `Some(list)`, replaces the parent's entity associations (an empty list clears them).
    ///
    /// The list is an implicit `one_of` (telemetry must satisfy at least one entry); each entry is an
    /// entity reference or a nested `one_of`/`all_of` expression.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity_associations: Option<Vec<EntityAssociation>>,

    /// Refines the brief description of the signal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brief: Option<String>,
    /// Refines the more elaborate description of the signal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Refines the stability of the signal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stability: Option<Stability>,
    /// Specifies if the signal is deprecated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<Deprecated>,
    /// Additional annotations for the signal.
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub annotations: BTreeMap<String, YamlValue>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_metric_parsing() {
        let yaml = r#"name: my_metric
brief: Test metric
stability: stable
instrument: histogram
unit: s
"#;
        let metric = serde_saphyr::from_str::<Metric>(yaml).expect("Failed to parse YAML string");
        assert_eq!(metric.instrument, InstrumentSpec::Histogram);
        assert_eq!(metric.unit, "s");
        assert!(serde_json::to_value(&metric)
            .unwrap()
            .get("advisory")
            .is_none());
    }

    #[test]
    fn test_histogram_boundaries_parsing() {
        let yaml =
            "name: duration\nbrief: Duration\nstability: stable\ninstrument: histogram\nunit: s\n";
        let empty: Metric = serde_saphyr::from_str(&format!("{yaml}advisory: {{}}")).unwrap();
        assert!(serde_json::to_value(empty)
            .unwrap()
            .get("advisory")
            .is_none());

        assert!(serde_saphyr::from_str::<Metric>(&format!("{yaml}advisory: null")).is_err());
        for invalid in [
            "unknown: [1]",
            "explicit_bucket_boundaries: null",
            "explicit_bucket_boundaries: 1",
        ] {
            let input = format!("{yaml}advisory:\n  {invalid}");
            assert!(serde_saphyr::from_str::<Metric>(&input).is_err(), "{input}");
        }
    }

    #[test]
    fn histogram_boundaries_require_numbers() {
        for bounds in [r#"["0.5", "1.5"]"#, "[0, '1']", "[false]", "[null]"] {
            let yaml = format!("explicit_bucket_boundaries: {bounds}");
            assert!(
                serde_saphyr::from_str::<MetricAdvisory>(&yaml).is_err(),
                "{yaml}"
            );
        }
        let valid: MetricAdvisory =
            serde_saphyr::from_str("explicit_bucket_boundaries: [-1, 0, 5e-1, 1.5]").unwrap();
        assert_eq!(
            valid.explicit_bucket_boundaries,
            Some(vec![-1.0, 0.0, 0.5, 1.5])
        );
    }

    #[test]
    fn test_instrument_spec_display() {
        assert_eq!(InstrumentSpec::Counter.to_string(), "counter");
        assert_eq!(InstrumentSpec::Gauge.to_string(), "gauge");
        assert_eq!(InstrumentSpec::Histogram.to_string(), "histogram");
        assert_eq!(InstrumentSpec::UpDownCounter.to_string(), "updowncounter");
    }
}
