// SPDX-License-Identifier: Apache-2.0

//! Translations from Weaver to Otel for metrics.

use crate::attributes::get_attribute_name_value;
use crate::attributes::get_attribute_name_value_v2;
use opentelemetry::global;
use opentelemetry::metrics::Meter;
use opentelemetry::KeyValue;
use weaver_forge::v1::registry::ResolvedRegistry;
use weaver_forge::v2::registry::ForgeResolvedRegistry;
use weaver_semconv::v1::group::GroupType;
use weaver_semconv::v1::group::InstrumentSpec;

/// Emit a single metric using the provided instrument spec
fn emit_metric(
    meter: &Meter,
    instrument: &InstrumentSpec,
    metric_name: String,
    unit: String,
    description: String,
    attributes: &[KeyValue],
    explicit_bucket_boundaries: Option<&[f64]>,
) {
    match instrument {
        InstrumentSpec::UpDownCounter => {
            let up_down_counter = meter
                .f64_up_down_counter(metric_name)
                .with_unit(unit)
                .with_description(description)
                .build();
            up_down_counter.add(1.0, attributes);
        }
        InstrumentSpec::Counter => {
            let counter = meter
                .f64_counter(metric_name)
                .with_unit(unit)
                .with_description(description)
                .build();
            counter.add(1.0, attributes);
        }
        InstrumentSpec::Gauge => {
            let gauge = meter
                .f64_gauge(metric_name)
                .with_unit(unit)
                .with_description(description)
                .build();
            gauge.record(1.0, attributes);
        }
        InstrumentSpec::Histogram => {
            let mut builder = meter
                .f64_histogram(metric_name)
                .with_unit(unit)
                .with_description(description);
            if let Some(bounds) = explicit_bucket_boundaries {
                builder = builder.with_boundaries(bounds.to_vec());
            }
            builder.build().record(1.0, attributes);
        }
    }
}

/// Uses the global meter_provider to emit metrics for all the defined
/// metrics in the registry
pub(crate) fn emit_metrics_for_registry(registry: &ResolvedRegistry) {
    let meter = global::meter("weaver");

    // Emit each metric to the OTLP receiver.
    for group in registry.groups.iter() {
        if group.r#type == GroupType::Metric {
            if let Some(instrument) = &group.instrument {
                let metric_name = group.metric_name.clone().unwrap_or("".to_owned());
                let unit = group.unit.clone().unwrap_or("".to_owned());
                let description = group.brief.clone();

                let attributes = group
                    .attributes
                    .iter()
                    .map(get_attribute_name_value)
                    .collect::<Vec<_>>();

                emit_metric(
                    &meter,
                    instrument,
                    metric_name,
                    unit,
                    description,
                    &attributes,
                    None,
                );
            }
        }
    }
}

pub(crate) fn emit_metrics_for_registry_v2(registry: &ForgeResolvedRegistry) {
    let meter = global::meter("weaver");

    // Emit each metric to the OTLP receiver.
    for metric in registry.registry.metrics.iter() {
        let instrument = weaver_semconv::convert::v2_instrument_to_v1(metric.instrument);
        let metric_name = metric.name.to_string();
        let unit = metric.unit.clone();
        let description = metric.common.brief.clone();

        let attributes = metric
            .attributes
            .iter()
            .map(|attr| get_attribute_name_value_v2(&attr.base))
            .collect::<Vec<_>>();

        emit_metric(
            &meter,
            &instrument,
            metric_name,
            unit,
            description,
            &attributes,
            metric.advisory.explicit_bucket_boundaries.as_deref(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentelemetry::metrics::MeterProvider;
    use opentelemetry_sdk::metrics::{
        data::{AggregatedMetrics, MetricData},
        InMemoryMetricExporter, SdkMeterProvider,
    };

    #[test]
    fn emit_histogram_boundaries() {
        let exporter = InMemoryMetricExporter::default();
        let provider = SdkMeterProvider::builder()
            .with_periodic_exporter(exporter.clone())
            .build();
        let meter = provider.meter("test");
        let bounds = [0.005, 0.25, 1.0];
        emit_metric(
            &meter,
            &InstrumentSpec::Histogram,
            "test.duration".to_owned(),
            "s".to_owned(),
            "Duration".to_owned(),
            &[],
            Some(&bounds),
        );
        provider.force_flush().unwrap();
        let finished = exporter.get_finished_metrics().unwrap();
        let metric = finished[0]
            .scope_metrics()
            .next()
            .unwrap()
            .metrics()
            .next()
            .unwrap();
        let AggregatedMetrics::F64(MetricData::Histogram(histogram)) = metric.data() else {
            panic!("expected an f64 histogram");
        };
        let point = histogram.data_points().next().unwrap();
        assert!(point.bounds().eq(bounds));
        assert!(point.bucket_counts().eq([0, 0, 1, 0]));
    }
}
