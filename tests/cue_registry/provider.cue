// SPDX-License-Identifier: Apache-2.0
@version(v0.18.0)
package registry

registry: {
	attributes: "demo.order.items": {
		type:      "int"
		brief:     "Number of items in an order."
		stability: "stable"
		examples:  [3]
	}
	metrics: "demo.orders": {
		instrument: "counter"
		unit:       "{order}"
		brief:      "Number of orders placed."
		stability:  "stable"
		attributes: "demo.order.items": requirement_level: "required"
	}
}
publication: {
	schema_url:  "https://demo.example/provider/1.0.0"
	stability:   "stable"
	description: "Order metrics provider."
}
