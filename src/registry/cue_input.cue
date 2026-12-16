// SPDX-License-Identifier: Apache-2.0
@version(v0.18.0)
package registry

#Input
#Input: {
	registry:    {attributes: {[string]: #Attribute}, metrics: {[string]: #Metric}}
	publication: {schema_url: string & !="", stability: #Stability, description?: string}
}
#Stability: "development" | "alpha" | "beta" | "release_candidate" | "stable" | "deprecated"
#Attribute: {
	type:      "int" | "string" | "double" | "boolean"
	brief:     string & !=""
	stability: #Stability
	examples?: [..._]
	if type == "int" {examples?: [...int64]}
	if type == "string" {examples?: [...string]}
	if type == "double" {examples?: [...number]}
	if type == "boolean" {examples?: [...bool]}
}
#Metric: {
	instrument: "counter"
	unit:       string & !=""
	brief:      string & !=""
	stability:  #Stability
	attributes: {[string]: {requirement_level: "required" | "recommended" | "opt_in"}}
}
_weaverOutput: close({
	definition: close({
		file_format: "definition/2"
		attributes: [for attrKey, attr in registry.attributes {close({
			key:       attrKey
			type:      attr.type
			brief:     attr.brief
			stability: attr.stability
			if attr.examples != _|_ {examples: attr.examples}
		})}]
		metrics: [for metricName, metric in registry.metrics {close({
			name:       metricName
			instrument: metric.instrument
			unit:       metric.unit
			brief:      metric.brief
			stability:  metric.stability
			attributes: [for bindingKey, binding in metric.attributes {close({
				ref:               bindingKey
				requirement_level: binding.requirement_level
			})}]
		})}]
	})
	manifest: close({
		file_format: "definition_manifest/2.0"
		schema_url:  publication.schema_url
		stability:   publication.stability
		if publication.description != _|_ {description: publication.description}
	})
})
