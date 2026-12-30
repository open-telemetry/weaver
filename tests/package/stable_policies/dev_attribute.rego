package after_resolution

import rego.v1

deny contains finding if {
    some metric in input.registry.metrics
    some attr in metric.attributes
    attr.stability == "development"
    finding := {
        "id": "metric_development_attribute",
        "message": sprintf("Metric '%s' references development attribute '%s'", [metric.name, attr.key]),
        "level": "violation",
        "context": {},
        "signal_type": "metric",
        "signal_name": metric.name,
    }
}
