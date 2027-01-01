---
applyTo: "schemas/semconv.schema.v2.json,schemas/definition-manifest.v2.json,schemas/semconv.resolved.v2.json,schemas/publication-manifest.v2.json,schemas/semconv.materialized.v2.json,crates/weaver_semconv/src/**,crates/weaver_resolved_schema/src/**,crates/weaver_resolver/src/**,crates/weaver_forge/src/v2/**"
---

# Schema change review

These schemas follow [schemas/stability_policy.md](../../schemas/stability_policy.md).
Read the code change, including Rust code that changes what Weaver accepts,
how it resolves, or what it writes, and flag the following:

- Flag a changed or widened property type, such as a string that can now also
  be an object. Suggest a new property and deprecating the old one.
- Flag a new required property, or an optional property made required.
- Flag a changed default value.
- Flag a tighter constraint on an existing property, such as a stricter
  pattern, unless it is opt-in.
- Flag an output property Weaver always writes that becomes optional or
  nullable.
- Flag a changed `description` that changes what an existing property or value
  means or how it resolves.
- Flag a new optional property if content without it no longer resolves the
  same way as before.
- Flag a new type or top-level section if an older Weaver can't drop it and
  still resolve the rest of the registry the same way.
- Flag an open enum whose default for unknown variants isn't a safe choice.
- Flag every new closed enum.
- Flag every bug fix that rejects previously accepted files.

If you're still unsure whether a change is breaking after reading the code,
raise it anyway and ask @open-telemetry/weaver-maintainers to decide.

Keep each comment to the problem and the fix direction.
