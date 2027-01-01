# Developer's Guide to using Weaver

This is an in-progress guide for how to use Weaver to develop your own Semantic Convention registry or codegen.

TODO - Add more getting started guides.

## JQ - Tips and Tricks

While JQ is extremely powerful, it can be finicky to use.  For example, fighting instances where JQ decides to repate a structure vs. nest a list can take some getting used to.

Using an explorer tool like [DevToolsDaily JQ playground](https://www.devtoolsdaily.com/jq_playground/) can dramatically improve your debugging journey in crafting the `jq` expressions you use in rendering templates.

To do so we recommend following [Creating a JSON output for your registry](#creating-a-json-output-for-your-registry) and then copy-paste your registry JSON as input into the JQ playground.

## Templates - Tips and Tricks

When designing JINJA templates, you can make use the `debug` function to output the context of the template at any point in time.  Simply add `{{ debug(ctx.some_variable) }}` to your template and you'll get a
JSON rendered view of whatever is passed into `debug` at that portion of the template.

## Policies - Tips and tricks

The OPA policy language REGO can be complicated to learn at first.  Using an explorer tool like [The Rego Playground](https://play.openpolicyagent.org) can be a dramatic aide in live debugging policy files and
understanding the language.  For full details on what `input` and `data` each policy stage receives, see [Policy Stages](/crates/weaver_checker/README.md#policy-stages).

- **`after_resolution` policies** (recommended; use instead of `before_resolution` for V2 registries): follow the [Creating a JSON output for your registry](#creating-a-json-output-for-your-registry) directions (passing `--v2` for V2 registries) and copy that JSON into the "input" of the Rego playground.
- **`before_resolution` policies** (V1 only): `before_resolution` policies do not run on V2 registries (with `--v2` they are skipped with a warning, and they are skipped on pre-resolved V2 registries). On V1 checks, `before_resolution` does not receive raw YAML converted directly to JSON; it receives each parsed semconv file serialized back by Weaver (which always includes a normalized `file_format` key and keeps V2 layout for `definition/2` files). Verify `before_resolution` rules with `weaver registry check` against your registry rather than relying on raw YAML-to-JSON conversion.

## Creating a JSON output for your registry

Often it's useful to have raw JSON output of your registry for debugging or tooling. To generate this
output, simply do the following (add `--v2` for the V2 materialized registry format):

```bash
weaver registry resolve -r <registry> -o resolved-registry.json -f json
```

Note: `weaver registry resolve` currently logs a deprecation warning (and does not accept `--future`), though it remains the command that outputs the materialized JSON expected by `after_resolution` policies and the Rego playground.

## Adding a new Semantic Convention Field

Let's assume that you want to add the field `display_name` to the semantic convention groups. It's an optional field
containing a string that represents the display name of the group. (For registry-specific metadata or
codegen/live-check hints, consider using [annotations](/schemas/semconv-syntax.v2.md#annotations) instead of adding a
new Rust struct field.)

1. Update the `weaver_semconv` crate to define the new field in [weaver_semconv/src/v1/group.rs](/crates/weaver_semconv/src/v1/group.rs) and/or [weaver_semconv/src/v2/attribute_group.rs](/crates/weaver_semconv/src/v2/attribute_group.rs). The
   data types defined in `weaver_semconv` are used to parse the registry YAML files. The following are some guidelines:
   - Optional fields should be defined as `Option<T>`. So `display_name` should be defined as `Option<String>`.
   - N-ary fields should be defined as `Vec<T>`.
   - Other data types are also supported, such as `bool`, `u64`, `f64`, `enum`, `BTreeMap`, and `BTreeSet`. Prefer `BTreeMap`/`BTreeSet` over `HashMap`/`HashSet` in serialized schema structs (and keep `#[derive(PartialOrd, Ord)]` updated on ordered/catalog types) so resolved schemas serialize deterministically.
   - Types must implement `serde::Deserialize` and `serde::Serialize`, plus `schemars::JsonSchema` for V2 schemas and feature-gated `#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]` on types exposed via the `openapi` feature (shared `weaver_semconv` field types and `weaver_resolved_schema`/`weaver_forge` V2 structs). Any custom `serde` implementation must keep `JsonSchema` and `utoipa::ToSchema` aligned with the serialized wire format.
2. Update the test data accordingly in [weaver_semconv/data](/crates/weaver_semconv/data).
3. Update all the unit tests to cover the new field. The easiest way to do this is to run the following command:
   - `cargo test --package weaver_semconv`
   - This command will run all the unit tests in the `weaver_semconv` crate.
   - The tests that fail will be the ones that need to be updated, and usually, the error message will guide you on what
   needs to be updated (most of the time, it's the addition of the new field in some struct or enum initialization).
4. Update the `weaver_resolved_schema` crate to add the corresponding new field in the "resolved" view of the registry.
This crate defines the data types used to represent the resolved view of the registry.
   - Add the new field in [weaver_resolved_schema/src/v1/registry.rs](/crates/weaver_resolved_schema/src/v1/registry.rs) and/or [weaver_resolved_schema/src/v2/registry.rs](/crates/weaver_resolved_schema/src/v2/registry.rs).
5. Update the `weaver_resolver` crate to define the mapping between the "non-resolved" and "resolved" views of the
registry.
   - Define the mapping in [weaver_resolver/src/v1/registry.rs](/crates/weaver_resolver/src/v1/registry.rs) and/or [weaver_resolver/src/v2/](/crates/weaver_resolver/src/v2/).
   - Run the unit tests to test your changes: `cargo test --package weaver_resolver`.
6. Update the `weaver_forge` crate to generate the new field in data structures used by the template engine.
   - Add the new field in [weaver_forge/src/v1/registry.rs](/crates/weaver_forge/src/v1/registry.rs) and/or [weaver_forge/src/v2/registry.rs](/crates/weaver_forge/src/v2/registry.rs).
   - Run the unit tests to test your changes: `cargo test --package weaver_forge`.
7. For V2 schema changes, regenerate the CI-checked JSON schemas (see [CONTRIBUTING.md](/CONTRIBUTING.md#how-to-build-and-test-a-change)), update the companion schema documentation ([schemas/semconv-syntax.v2.md](/schemas/semconv-syntax.v2.md) and [schemas/semconv-schemas.md](/schemas/semconv-schemas.md)), update the resolver's [golden V2 snapshots](/crates/weaver_resolver/README.md#golden-v2-snapshots) if resolved output changed, and run `cargo build && cargo xtask schema-compat` (bumping the relevant `FileFormat` minor version in `weaver_semconv` when adding a new property path to a versioned V2 schema).
8. Update your templates to use the new field and use the `weaver registry generate` command to generate and test the
new templates.

Note: A simplification of the process is under development to make this process a bit easier. Indeed steps 4 and 6 are 
somewhat repetitive and could merged into a single step (see this [GH issue](https://github.com/open-telemetry/weaver/issues/208)).
