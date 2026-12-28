// SPDX-License-Identifier: Apache-2.0

//! Intermediary format for telemetry sample spans

use std::rc::Rc;

use cel::{Context, SerializationError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use weaver_checker::FindingLevel;
use weaver_semconv::v1::group::InstrumentSpec;

use crate::{
    advice::{add_entity_association_findings, FindingBuilder},
    cel::{bind_signal_context, AttributeMap, Matchable},
    live_checker::LiveChecker,
    matcher::{SampleMatch, SignalKind},
    sample_attribute::SampleAttribute,
    sample_instrumentation_scope::SampleInstrumentationScope,
    sample_resource::SampleResource,
    Advisable, Error, FindingId, LiveCheckResult, LiveCheckRunner, LiveCheckStatistics,
    MatchedSignalV2, Sample, SampleRef, SampleType, VersionedSignal,
};

/// Represents the instrument type of a metric
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum SampleInstrument {
    /// Supported instrument types
    Supported(InstrumentSpec),
    /// Unsupported instrument types
    Unsupported(String),
}

/// The data point types of a metric
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum DataPoints {
    /// Number data points
    Number(Vec<SampleNumberDataPoint>),
    /// Histogram data points
    Histogram(Vec<SampleHistogramDataPoint>),
    /// Exponential histogram data points
    ExponentialHistogram(Vec<SampleExponentialHistogramDataPoint>),
}

impl<'de> Deserialize<'de> for DataPoints {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Both histogram types accept just attributes and count. Trying the explicit
        // type first would silently discard exponential buckets and report empty bounds.
        let points = Vec::<Value>::deserialize(deserializer)?;
        let has_field = |fields: &[&str]| {
            points
                .iter()
                .any(|point| fields.iter().any(|key| point.get(key).is_some()))
        };
        let explicit = has_field(&["explicit_bounds", "bucket_counts"]);
        let exponential = has_field(&[
            "scale",
            "positive",
            "negative",
            "zero_count",
            "zero_threshold",
        ]);
        if explicit && exponential {
            return Err(serde::de::Error::custom(
                "cannot mix explicit and exponential histogram data points",
            ));
        }
        if points.is_empty() || has_field(&["value"]) {
            serde_json::from_value(Value::Array(points)).map(Self::Number)
        } else if exponential {
            serde_json::from_value(Value::Array(points)).map(Self::ExponentialHistogram)
        } else {
            serde_json::from_value(Value::Array(points)).map(Self::Histogram)
        }
        .map_err(serde::de::Error::custom)
    }
}

/// Represents a single data point of a metric
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SampleNumberDataPoint {
    /// The set of key/value pairs that uniquely identify the timeseries from
    /// where this point belongs
    pub attributes: Vec<SampleAttribute>,
    /// The value of the data point, can be a double or int64
    pub value: Value,
    /// Flags that apply to this specific data point
    #[serde(default)]
    pub flags: u32,
    /// List of exemplars collected from measurements that were used to form the data point
    #[serde(default)]
    pub exemplars: Vec<SampleExemplar>,
    /// Live check result
    pub live_check_result: Option<LiveCheckResult>,
    /// Start timestamp from the OTLP data point in RFC3339 format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_time: Option<String>,
    /// End timestamp from the OTLP data point in RFC3339 format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_time: Option<String>,
}

impl Advisable for SampleNumberDataPoint {
    fn as_sample_ref(&self) -> SampleRef<'_> {
        SampleRef::NumberDataPoint(self)
    }

    fn entity_type(&self) -> &str {
        "data_point"
    }
}

impl LiveCheckRunner for SampleNumberDataPoint {
    fn run_live_check(
        &mut self,
        live_checker: &mut LiveChecker,
        stats: &mut LiveCheckStatistics,
        parent: Option<Rc<SampleMatch>>,
        parent_signal: &Sample,
    ) -> Result<(), Error> {
        let mut result = self.run_advisors(live_checker, stats, parent.clone(), parent_signal)?;
        if let Some(sample_match) = parent.as_deref() {
            sample_match.add_attribute_findings(
                &SampleRef::NumberDataPoint(self),
                &self.attributes,
                &mut result,
                live_checker,
                parent_signal,
            );
        }
        self.live_check_result = Some(result);
        stats.maybe_add_live_check_result(self.live_check_result.as_ref());
        self.attributes
            .run_live_check(live_checker, stats, parent.clone(), parent_signal)?;
        self.exemplars
            .run_live_check(live_checker, stats, parent.clone(), parent_signal)?;
        Ok(())
    }
}

/// Represents a single histogram data point of a metric
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SampleHistogramDataPoint {
    /// The set of key/value pairs that uniquely identify the timeseries from
    /// where this point belongs
    pub attributes: Vec<SampleAttribute>,
    /// Number of values in the population. Must be non-negative. This
    /// value must be equal to the sum of the "bucket_counts" fields.
    pub count: u64,
    /// Sum of the values in the population. If count is zero then this field
    /// must be zero.
    pub sum: Option<f64>,
    /// Array of bucket counts. The sum of the bucket_counts must equal the value in the count field.
    #[serde(default)]
    pub bucket_counts: Vec<u64>,
    /// Explicit bounds for the bucket boundaries.
    #[serde(default)]
    pub explicit_bounds: Vec<f64>,
    /// Minimum value over the time period
    pub min: Option<f64>,
    /// Maximum value over the time period
    pub max: Option<f64>,
    /// Flags that apply to this specific data point
    #[serde(default)]
    pub flags: u32,
    /// List of exemplars collected from measurements that were used to form the data point
    #[serde(default)]
    pub exemplars: Vec<SampleExemplar>,
    /// Live check result
    pub live_check_result: Option<LiveCheckResult>,
    /// Start timestamp from the OTLP data point in RFC3339 format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_time: Option<String>,
    /// End timestamp from the OTLP data point in RFC3339 format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_time: Option<String>,
}

impl Advisable for SampleHistogramDataPoint {
    fn as_sample_ref(&self) -> SampleRef<'_> {
        SampleRef::HistogramDataPoint(self)
    }

    fn entity_type(&self) -> &str {
        "data_point"
    }
}

impl LiveCheckRunner for SampleHistogramDataPoint {
    fn run_live_check(
        &mut self,
        live_checker: &mut LiveChecker,
        stats: &mut LiveCheckStatistics,
        parent: Option<Rc<SampleMatch>>,
        parent_signal: &Sample,
    ) -> Result<(), Error> {
        let mut result = self.run_advisors(live_checker, stats, parent.clone(), parent_signal)?;
        if let Some(sample_match) = parent.as_deref() {
            sample_match.add_attribute_findings(
                &SampleRef::HistogramDataPoint(self),
                &self.attributes,
                &mut result,
                live_checker,
                parent_signal,
            );
        }
        self.live_check_result = Some(result);
        stats.maybe_add_live_check_result(self.live_check_result.as_ref());
        self.attributes
            .run_live_check(live_checker, stats, parent.clone(), parent_signal)?;
        self.exemplars
            .run_live_check(live_checker, stats, parent.clone(), parent_signal)?;
        Ok(())
    }
}

/// Represents a set of buckets in an exponential histogram
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SampleExponentialHistogramBuckets {
    /// Bucket index of the first entry in the bucket_counts array
    pub offset: i32,
    /// Array of count values for buckets
    pub bucket_counts: Vec<u64>,
}

/// Represents a single exponential histogram data point of a metric
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SampleExponentialHistogramDataPoint {
    /// The set of key/value pairs that uniquely identify the timeseries from
    /// where this point belongs
    pub attributes: Vec<SampleAttribute>,
    /// Number of values in the population. Must be non-negative and equal to the sum of
    /// bucket counts plus zero_count
    pub count: u64,
    /// Sum of the values in the population. If count is zero then this field must be zero
    pub sum: Option<f64>,
    /// Resolution of the histogram, defining the power base where base = (2^(2^-scale))
    #[serde(default)]
    pub scale: i32,
    /// Count of values that are exactly zero or within the zero region
    #[serde(default)]
    pub zero_count: u64,
    /// Contains the positive range of exponential bucket counts
    pub positive: Option<SampleExponentialHistogramBuckets>,
    /// Contains the negative range of exponential bucket counts
    pub negative: Option<SampleExponentialHistogramBuckets>,
    /// Flags that apply to this specific data point
    #[serde(default)]
    pub flags: u32,
    /// Minimum value over the time period
    pub min: Option<f64>,
    /// Maximum value over the time period
    pub max: Option<f64>,
    /// Width of the zero region defined as [-ZeroThreshold, ZeroThreshold]
    #[serde(default)]
    pub zero_threshold: f64,
    /// List of exemplars collected from measurements that were used to form the data point
    #[serde(default)]
    pub exemplars: Vec<SampleExemplar>,
    /// Live check result
    pub live_check_result: Option<LiveCheckResult>,
    /// Start timestamp from the OTLP data point in RFC3339 format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_time: Option<String>,
    /// End timestamp from the OTLP data point in RFC3339 format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_time: Option<String>,
}

impl Advisable for SampleExponentialHistogramDataPoint {
    fn as_sample_ref(&self) -> SampleRef<'_> {
        SampleRef::ExponentialHistogramDataPoint(self)
    }

    fn entity_type(&self) -> &str {
        "data_point"
    }
}

impl LiveCheckRunner for SampleExponentialHistogramDataPoint {
    fn run_live_check(
        &mut self,
        live_checker: &mut LiveChecker,
        stats: &mut LiveCheckStatistics,
        parent: Option<Rc<SampleMatch>>,
        parent_signal: &Sample,
    ) -> Result<(), Error> {
        let mut result = self.run_advisors(live_checker, stats, parent.clone(), parent_signal)?;
        if let Some(sample_match) = parent.as_deref() {
            sample_match.add_attribute_findings(
                &SampleRef::ExponentialHistogramDataPoint(self),
                &self.attributes,
                &mut result,
                live_checker,
                parent_signal,
            );
        }
        self.live_check_result = Some(result);
        stats.maybe_add_live_check_result(self.live_check_result.as_ref());
        self.attributes
            .run_live_check(live_checker, stats, parent.clone(), parent_signal)?;
        self.exemplars
            .run_live_check(live_checker, stats, parent.clone(), parent_signal)?;
        Ok(())
    }
}

/// Represents an exemplar, which is a sample input measurement
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SampleExemplar {
    /// Key/value pairs that were filtered out by the aggregator, but recorded alongside the measurement
    pub filtered_attributes: Vec<SampleAttribute>,
    /// Value of the measurement that was recorded (as double or int)
    pub value: Value,
    /// Time when the exemplar was recorded
    pub timestamp: String,
    /// Span ID of the exemplar trace
    pub span_id: String,
    /// Trace ID of the exemplar trace
    pub trace_id: String,
    /// Live check result
    pub live_check_result: Option<LiveCheckResult>,
}

impl Advisable for SampleExemplar {
    fn as_sample_ref(&self) -> SampleRef<'_> {
        SampleRef::Exemplar(self)
    }

    fn entity_type(&self) -> &str {
        "exemplar"
    }
}

impl LiveCheckRunner for SampleExemplar {
    fn run_live_check(
        &mut self,
        live_checker: &mut LiveChecker,
        stats: &mut LiveCheckStatistics,
        parent: Option<Rc<SampleMatch>>,
        parent_signal: &Sample,
    ) -> Result<(), Error> {
        self.live_check_result =
            Some(self.run_advisors(live_checker, stats, parent.clone(), parent_signal)?);
        stats.maybe_add_live_check_result(self.live_check_result.as_ref());
        self.filtered_attributes.run_live_check(
            live_checker,
            stats,
            parent.clone(),
            parent_signal,
        )?;
        Ok(())
    }
}

/// Represents a single summary data point of a metric
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SampleSummaryDataPoint {
    /// The attributes of the data point
    pub attributes: Vec<SampleAttribute>,
}

/// Represents a sample telemetry span parsed from any source
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SampleMetric {
    /// Metric name.
    pub name: String,
    /// Type of the metric (e.g. gauge, histogram, ...).
    pub instrument: SampleInstrument,
    /// Unit of the metric.
    pub unit: String,
    /// Data points of the metric.
    pub data_points: Option<DataPoints>,
    /// Shared instrumentation scope that produced this metric (not serialized).
    #[serde(skip)]
    pub instrumentation_scope: Option<Rc<SampleInstrumentationScope>>,
    /// Live check result
    pub live_check_result: Option<LiveCheckResult>,
    /// Reference to the parent resource (not serialized)
    #[serde(skip)]
    pub resource: Option<Rc<SampleResource>>,
}

impl LiveCheckRunner for SampleMetric {
    fn run_live_check(
        &mut self,
        live_checker: &mut LiveChecker,
        stats: &mut LiveCheckStatistics,
        _parent: Option<Rc<SampleMatch>>,
        parent_signal: &Sample,
    ) -> Result<(), Error> {
        let mut result = LiveCheckResult::new();
        // The match runs before the advisors, so they check the instrument,
        // unit and attributes against the matcher's `signal`.
        let natural = live_checker.find_metric(&self.name);
        let sample_match = live_checker.match_for(self, natural);
        live_checker.record_match(&sample_match);
        // A refinement match counts toward the refinement and its base, not the
        // metric name.
        let refinement = sample_match.refinement();
        if let Some((id, base_id)) = refinement {
            stats.add_refinement_to_coverage(SignalKind::Metric, id, base_id);
        }
        let counted_as_refinement = refinement.is_some();
        let semconv_metric = sample_match.signal.clone();
        // Coverage counts against the signal the match resolved, which a
        // matcher can change. A v1 group is the exception: its id is not the
        // metric name.
        let matched = semconv_metric.is_some();
        let coverage_name = match semconv_metric.as_deref() {
            Some(VersionedSignal::V2(MatchedSignalV2::Metric(metric))) => metric.name.to_string(),
            _ => self.name.clone(),
        };
        // Raised only when no matcher named a signal.
        if semconv_metric.is_none() {
            let finding = FindingBuilder::new(FindingId::MissingMetric)
                .message("Metric does not exist in the registry.")
                .level(FindingLevel::Violation)
                .signal(parent_signal)
                .build_and_emit(
                    &SampleRef::Metric(self),
                    live_checker.otlp_emitter.as_ref().map(|rc| rc.as_ref()),
                    parent_signal,
                );

            let sample_ref = SampleRef::Metric(self);
            result.add_advice(finding, live_checker.finding_modifier.as_ref(), &sample_ref);
        }
        for advisor in live_checker.advisors.iter_mut() {
            let sample_ref = SampleRef::Metric(self);
            let advice_list = advisor.advise(
                sample_ref.clone(),
                parent_signal,
                None,
                semconv_metric.clone(),
                live_checker.otlp_emitter.clone(),
            )?;
            result.add_advice_list(
                advice_list,
                live_checker.finding_modifier.as_ref(),
                &sample_ref,
            );
        }
        add_entity_association_findings(
            semconv_metric.as_deref(),
            &SampleRef::Metric(self),
            &mut result,
            live_checker,
            parent_signal,
        );

        // A metric's attributes are on its data points. Each data point checks
        // them against this match.
        sample_match.set_match_info(&SampleRef::Metric(self), &mut result, live_checker);
        let semconv_metric = Some(Rc::new(sample_match));

        // Get advice for the data points
        match &mut self.data_points {
            Some(DataPoints::Number(points)) => {
                points.run_live_check(
                    live_checker,
                    stats,
                    semconv_metric.clone(),
                    parent_signal,
                )?;
            }
            Some(DataPoints::Histogram(points)) => {
                points.run_live_check(
                    live_checker,
                    stats,
                    semconv_metric.clone(),
                    parent_signal,
                )?;
            }
            Some(DataPoints::ExponentialHistogram(points)) => {
                points.run_live_check(
                    live_checker,
                    stats,
                    semconv_metric.clone(),
                    parent_signal,
                )?;
            }
            _ => (),
        }

        self.live_check_result = Some(result);
        stats.inc_entity_count("metric");
        stats.maybe_add_live_check_result(self.live_check_result.as_ref());
        if !counted_as_refinement {
            stats.add_metric_name_to_coverage(coverage_name, matched);
        }
        Ok(())
    }
}

impl Matchable for SampleMetric {
    fn sample_type(&self) -> SampleType {
        SampleType::Metric
    }

    fn bind(&self, context: &mut Context<'_, '_>) -> Result<(), SerializationError> {
        context.add_variable("name", &self.name)?;
        context.add_variable("unit", &self.unit)?;
        context.add_variable("instrument", &self.instrument)?;
        context.add_variable("attributes", self.agreed_attributes())?;
        bind_signal_context(
            self.resource.as_deref(),
            self.instrumentation_scope.as_deref(),
            context,
        )
    }
}

impl SampleMetric {
    /// The attributes that have the same value on every data point. A key
    /// whose value differs between points is not included.
    fn agreed_attributes(&self) -> AttributeMap<'_> {
        let attributes: Box<dyn Iterator<Item = &SampleAttribute>> = match &self.data_points {
            Some(DataPoints::Number(points)) => {
                Box::new(points.iter().flat_map(|point| point.attributes.iter()))
            }
            Some(DataPoints::Histogram(points)) => {
                Box::new(points.iter().flat_map(|point| point.attributes.iter()))
            }
            Some(DataPoints::ExponentialHistogram(points)) => {
                Box::new(points.iter().flat_map(|point| point.attributes.iter()))
            }
            None => Box::new(std::iter::empty()),
        };
        let mut agreed = AttributeMap::new();
        let mut disputed = Vec::new();
        for attribute in attributes {
            if let Some(held) = agreed.insert(attribute.name.as_str(), &attribute.value) {
                if *held != attribute.value {
                    disputed.push(attribute.name.as_str());
                }
            }
        }
        for name in disputed {
            let _ = agreed.remove(name);
        }
        agreed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cel::evaluate;

    fn parse(json: &str) -> SampleMetric {
        serde_json::from_str(json).expect("the fixture parses")
    }

    #[test]
    fn conflicting_histogram_boundaries_are_rejected() {
        let explicit = serde_json::json!({
            "attributes": [], "count": 0, "explicit_bounds": [1], "bucket_counts": [0, 0]
        });
        let exponential = serde_json::json!({"attributes": [], "count": 0, "scale": 2});
        let mut both = explicit.clone();
        both["scale"] = 2.into();
        for points in [
            vec![explicit.clone(), exponential.clone()],
            vec![exponential, explicit],
            vec![both],
        ] {
            let error = serde_json::from_value::<DataPoints>(Value::Array(points)).unwrap_err();
            assert!(error.to_string().contains("explicit and exponential"));
        }
    }

    /// The attributes are the data points together.
    #[test]
    fn a_metric_binds_its_name_unit_instrument_and_attributes() {
        let metric = parse(include_str!(
            "../fixtures/cel/metric-common/metric-myapp-checkout-duration.json"
        ));
        let when = r#"name == "myapp.checkout.duration" && unit == "s" && instrument == "histogram"
            && attributes["myapp.checkout.stage"] == "payment"
            && attributes["myapp.tenant.code"] == "acme-eu""#;
        assert!(evaluate(when, &metric).expect("it evaluates"));
    }

    #[test]
    fn a_key_the_data_points_disagree_on_is_left_out() {
        let metric = parse(
            r#"{
              "name": "myapp.checkout.duration",
              "instrument": "histogram",
              "unit": "s",
              "data_points": [
                { "attributes": [{ "name": "myapp.checkout.stage", "value": "payment" },
                                 { "name": "myapp.tenant.code", "value": "acme-eu" }],
                  "value": 0.42 },
                { "attributes": [{ "name": "myapp.checkout.stage", "value": "cart" },
                                 { "name": "myapp.tenant.code", "value": "acme-eu" }],
                  "value": 1.13 }
              ],
              "live_check_result": null
            }"#,
        );
        let when = r#"attributes["myapp.tenant.code"] == "acme-eu"
            && !("myapp.checkout.stage" in attributes)"#;
        assert!(evaluate(when, &metric).expect("it evaluates"));
    }
}
