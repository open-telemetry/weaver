package live_check_advice

import rego.v1

import data.live_check_advice.builtin

# Use pre-computed sets from jq
attributes_set := data.attributes_set

deprecated_attributes_set := data.deprecated_attributes_set

namespaces_to_check_set := data.namespaces_to_check_set

name_regex := "^[a-z][a-z0-9]*([._][a-z0-9]+)*$"

derive_namespaces(name) := [
concat(".", array.slice(parts, 0, i)) |
	parts := split(name, ".")
	count(parts) > 1 # Only derive namespaces if there are at least 2 parts

	# Stop at count(parts)-1 to exclude the full attribute name
	some i in numbers.range(1, count(parts) - 1)
]

# checks attribute has a namespace
deny contains builtin.make_advice(advice_type, advice_level, advice_context, message) if {
	input.sample.attribute
	not contains(input.sample.attribute.name, ".")
	advice_type := "missing_namespace"
	advice_level := "improvement"
	advice_context := {"attribute_key": input.sample.attribute.name}
	message := sprintf("Attribute key '%s' must include a namespace (e.g. '{namespace}.{attribute_key}')", [input.sample.attribute.name])
}

# checks attribute name format
deny contains builtin.make_advice(advice_type, advice_level, advice_context, message) if {
	input.sample.attribute
	not resolves_to_template
	not regex.match(name_regex, input.sample.attribute.name)
	advice_type := "invalid_format"
	advice_level := "violation"
	advice_context := {"attribute_key": input.sample.attribute.name}
	message := sprintf("Attribute key '%s' does not match name formatting rules.", [input.sample.attribute.name])
}

# checks metric name format
deny contains builtin.make_advice_with_signal_info(advice_type, advice_level, advice_context, signal_name, signal_type, message) if {
	input.sample.metric
	not regex.match(name_regex, input.sample.metric.name)
	advice_type := "invalid_format"
	advice_level := "violation"
	advice_context := {"metric_name": input.sample.metric.name}
	signal_name := input.sample.metric.name
	signal_type := "metric"
	message := sprintf("Metric name '%s' does not match name formatting rules.", [input.sample.metric.name])
}

# Histogram boundaries are advisory. SDK views may choose different buckets.
deny contains builtin.make_advice(advice_type, advice_level, advice_context, message) if {
	actual := input.sample.histogram_data_point.explicit_bounds
	expected := input.registry_group.advisory.explicit_bucket_boundaries
	actual != expected
	advice_type := "bucket_boundaries_mismatch"
	advice_level := "information"
	advice_context := {"explicit_bounds": actual, "expected": expected}
	message := sprintf("Histogram bucket boundaries %v differ from the recommended boundaries %v.", [actual, expected])
}

# checks attribute namespace doesn't collide with existing attributes
deny contains builtin.make_advice(advice_type, advice_level, advice_context, message) if {
	input.sample.attribute

	# Skip if no namespace
	contains(input.sample.attribute.name, ".")

	# Get input namespaces
	namespaces := derive_namespaces(input.sample.attribute.name)

	# Find collision
	some ns in namespaces
	attributes_set[ns]
	not deprecated_attributes_set[ns]

	advice_type := "illegal_namespace"
	advice_level := "violation"
	advice_context := {"attribute_key": input.sample.attribute.name, "namespace": ns}
	message := sprintf("Namespace '%s' collides with existing attribute '%s'", [ns, input.sample.attribute.name])
}

# provides advice if the attribute extends an existing namespace
deny contains builtin.make_advice(advice_type, advice_level, advice_context, message) if {
	input.sample.attribute

	# Skip checks first (fail fast)
	contains(input.sample.attribute.name, ".") # Must have at least one namespace
	input.registry_attribute == null

	# Get input namespaces
	namespaces := derive_namespaces(input.sample.attribute.name)

	# Find matches - check keys in set
	matches := [ns | some ns in namespaces; namespaces_to_check_set[ns]]
	count(matches) > 0

	# Get the last match (most specific namespace)
	namespace := matches[count(matches) - 1]

	advice_type := "extends_namespace"
	advice_level := "information"
	advice_context := {"attribute_key": input.sample.attribute.name, "namespace": namespace}
	message := sprintf("Attribute key '%s' collides with existing namespace '%s'", [input.sample.attribute.name, namespace])
}

# Whether the sample's attribute resolves to a template definition
resolves_to_template if {
	is_string(input.registry_attribute.type)
	startswith(input.registry_attribute.type, "template[")
}
