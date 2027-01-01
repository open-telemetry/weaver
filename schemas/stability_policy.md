# Stability policy: schemas

**Status**: [Development](https://opentelemetry.io/docs/specs/otel/document-status)

This policy takes effect for a schema once that schema is declared stable. It does not apply to schemas that are not yet stable.

Scope:

- Input schemas: [definition](semconv-schemas.md#definition-schema) (`definition/2.*`) and [definition manifest](semconv-schemas.md#definition-manifest) (`definition_manifest/2.*`).
- Output schemas: [resolved registry](semconv-schemas.md#resolved-schema) (`resolved/2.*`), [publication manifest](semconv-schemas.md#publication-manifest) (`manifest/2.*`), and [materialized registry](semconv-schemas.md#materialized-resolved-schema).

Output schemas are also input: Weaver reads a published registry when another registry depends on it, and templates, jq filters, Rego policies, and other tools read the materialized registry.

The materialized registry has no `file_format` because it is not published as is.

The schemas and Weaver follow [OpenTelemetry versioning and stability](https://github.com/open-telemetry/opentelemetry-specification/blob/main/specification/versioning-and-stability.md).

## Versions

- `file_format` is `<kind>/<major>.<minor>`. Breaking changes need a new major version; other changes to what Weaver accepts or writes go into a new minor version. Wording-only changes, such as description edits, don't change the version. Omitting the minor version (for example, `definition/2`) is a shortcut for the latest minor version the current Weaver release supports.
- All schemas share one minor version. A change to any of them bumps the minor version for all of them.
- A registry can mix minor versions across its files, its manifest, and its dependencies.
- Each Weaver release supports all minor versions of its major version up to the latest one it was built with. A release that introduces a new major version also supports published registries of the previous major version, so a registry doesn't have to wait for all its dependencies to republish. Loading fails on any other major version.
- Weaver writes the latest minor version it supports, for example `resolved/2.3` and `manifest/2.3`, regardless of the versions its definitions and dependencies declare.

## Published registries

A published registry is immutable: a schema URL version is published once and never republished.

Readers of output schemas should ignore properties they don't know. Open enums can get new values in a minor version; Weaver itself handles them with the [documented fallbacks](#existing-enums).

Weaver omits optional properties that are `null` or empty, and always writes properties that have a documented default.

## Evolving stable schemas

Signal definitions use two kinds of properties:

- Schema properties: properties defined and documented in the JSON schema.
- Annotations: free-form key-value pairs under `annotations`.

Schema properties describe what instrumentation sets through the OpenTelemetry API and what the telemetry looks like in OTLP. When adding or changing schema properties:

- SDK-only concepts, such as metric views or aggregations, are not schema properties.
- Information that only affects documentation or code generation, and has no effect on the structure or presence of telemetry in OTLP, is not a schema property.
- Schema properties prefer stable OpenTelemetry APIs and follow their naming and structure.
- A concept that is not yet stable in the OpenTelemetry specification starts as an annotation and becomes a schema property once it is stable in the specification. The annotation may then be deprecated. Setting both is allowed, so a registry keeps working with older Weaver releases that only know the annotation; the schema property takes precedence, and Weaver warns when they disagree.

Stability guarantees apply to schema properties and to annotations Weaver explicitly documents and recognizes.

## Types of changes

- [Backward-breaking changes](#backward-compatibility): content from an older minor version fails to load, or can't be read by existing readers, in a newer Weaver release. Required within a major version.
- [Forward-breaking changes](#forward-compatibility): content from a newer minor version fails to load in an older Weaver release. Best effort.
- Behavioral changes: files still load, but validation, defaults, resolution, or output produce different results. Breaking unless they come with a new feature, are opt-in, or meet the [bug-fix bar](#bug-fixes). See [output schemas](#output-schemas) and [checks](#checks).

## Backward compatibility

The same rules apply to input and output schemas: an input change is breaking if it changes output in a way that breaks its readers. Output schemas add a few [constraints](#output-schemas).

Allowed in a minor version:

- A new optional property. Content without the property resolves as it did before the property existed.
- A new type or top-level section, such as a new kind of signal, that an older Weaver can safely drop.
- A new variant of an open enum.
- Relaxing a constraint, such as allowing more characters in ids.
- Deprecating a property or value (the old form stays accepted with a warning).
- [Fixing a bug](#bug-fixes).

Breaking, requires a new major version:

| Breaking change | Within a major version, instead |
| --- | --- |
| Removing or renaming a property or value | Keep accepting the old name with a deprecation warning |
| Adding a required property, or making an optional property required | Add an optional property with a default or safe absence behavior |
| Changing the meaning or default of an existing property or value | Add a new property or value and deprecate the old one |
| Changing or widening the type of a property (for example, accepting both a string and a structured object) | Add a new property and deprecate the old one; open variant types can still get new variants |
| Tightening a constraint so that valid files become invalid | Make the stricter check opt-in |
| Adding a variant to a closed enum | Avoid; closed enums are not expected to change |

### Output schemas

- Breaking: making a property Weaver always writes optional or nullable. When the corresponding input becomes optional, Weaver writes its default.
- Allowed: narrowing what Weaver writes (a narrower type, a stricter constraint, an optional property that is now always present).
- Allowed: the same definitions produce different output in a newer Weaver release, for example when a new feature adds properties to the resolved registry. This is a behavioral change.

### Bug fixes

A bug fix that changes behavior is allowed in a minor version only if:

- it fixes clearly unintended behavior, such as a documented rule that was accidentally skipped,
- leaving it unfixed causes real harm, such as incorrect resolution or invalid output,
- its impact is minimal: reasonable registries are not affected.

### Checks

- A new feature can come with new failing checks.
- A new failing check on an existing feature is opt-in until the next major version.
- New warnings can be added at any time.

## Forward compatibility

A file in a registry or in one of its dependencies, including a published registry, can declare a newer minor version than the installed Weaver release supports.

Schema changes are designed so that an older Weaver can load such files, and forward compatibility is broken in a minor version only when no forward-compatible design works and the benefit is significant. New properties should be safe to ignore: an older Weaver that drops them resolves the rest of the file the same way a newer Weaver does.

### Enums

Enums and variant types are open by default. Whether a type is open or closed is decided when it is introduced.

- An open enum gets a fallback when it is introduced: an unknown variant becomes a safe default, or is dropped along with its enclosing element.
- An enum is closed only when it has no safe fallback and its set of variants is not expected to change (for example, metric `instrument`). Closing an enum needs a justification in review.

#### Existing enums

| Enum | Policy | Unknown variant in a newer minor version |
| --- | --- | --- |
| attribute `type` | open | becomes `any` |
| `requirement_level` | open | becomes `opt_in` |
| `stability` | open | becomes `development` |
| `deprecated.reason` | open | becomes `uncategorized` |
| attribute group `visibility` | open | becomes `internal` |
| `instrument` | closed | error |
| span `kind` | closed | error |

### Weaver behavior

Weaver validates annotations it explicitly documents and recognizes the same way as schema properties.

Files with a supported minor version are always validated strictly: unknown properties, types, and variants are errors. Strict mode (`--strict`) applies the same validation to files with a newer minor version, including in dependencies.

In default (lenient) mode:

- Weaver loads files with a newer minor version, including in dependencies.
- In those files, Weaver drops unknown properties, types and sections, and applies open enum fallbacks.
- Weaver fails on unknown variants of closed enums and on invalid content it understands.
- Weaver warns about everything it dropped, replaced, or ignored.
- Resolution, checks and generation run on the content Weaver loaded.

## Not covered

No guarantees are provided for:

- Key order, comments and YAML formatting.
- List order, unless the schema documents it (for example, `dependencies` in a resolved registry is sorted by schema URL).
- Error types and messages in diagnostics.
