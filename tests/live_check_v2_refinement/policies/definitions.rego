package live_check_advice

import rego.v1

# Reports whether the matched signal holds the base or the lenient requirement level of myapp.host.
deny contains make_advice(advice_type, "information", {}, signal) if {
	some attribute in input.registry_group.attributes
	attribute.key == "myapp.host"
	advice_type := definition_type(attribute.requirement_level)
	signal := object.get(input.registry_group, "type", input.registry_group.name)
}

# Reports whether the matched attribute holds the base or the lenient brief.
deny contains make_advice(advice_type, "information", {}, input.registry_attribute.brief) if {
	input.registry_attribute.key == "myapp.host"
	advice_type := {"The host.": "base_attribute", "Refined host.": "refined_attribute"}[input.registry_attribute.brief]
}

definition_type("required") := "base_group"

definition_type(level) := "refined_group" if level.conditionally_required

make_advice(advice_type, advice_level, advice_context, message) := {
	"type": "advice",
	"advice_type": advice_type,
	"advice_level": advice_level,
	"advice_context": advice_context,
	"message": message,
}
