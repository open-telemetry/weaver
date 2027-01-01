# Schema Evolution

Dos and don'ts for changing the v2 schemas (definition, definition manifest,
resolved registry, publication manifest, materialized registry). The full contract is
[schemas/stability_policy.md](../../schemas/stability_policy.md).

## Do

- Model schema properties (properties defined in the JSON schema) on what
  instrumentation sets through the OpenTelemetry API and what appears in OTLP.
- Follow the naming and structure of stable OpenTelemetry APIs.
- Start a concept that isn't stable in the OpenTelemetry specification as an
  annotation, and promote it to a schema property once it is stable.
- Add new properties as optional, with a default or a safe absence behavior.
- Make new types and sections safe for an older Weaver to drop.
- Define a default value for an open enum when you introduce it. An older
  Weaver uses it for variants it doesn't know.
- Add a new property and deprecate the old one when you need a different type.
- Make stricter checks on existing features opt-in.

## Don't

- Don't add SDK-only concepts, such as metric views or aggregations, as schema
  properties.
- Don't add schema properties that only configure documentation or code
  generation behavior.
- Don't change the meaning or default of an existing property or value.
- Don't add closed enums without a strong reason.
- Don't make a property Weaver always writes optional or nullable; write its
  default instead.
- Don't ship a bug fix that rejects previously accepted files unless it meets
  the [bug-fix bar](../../schemas/stability_policy.md#bug-fixes).
