# Weaver Policy Engine

- [Overview](#overview)
- [Objectives](#objectives)
- [Policy Engine Features](#policy-engine-features)
- [Implementation](#implementation)
  - [Policy Definition and Verification](#policy-definition-and-verification)
  - [Usage](#usage)
- [Creating Rules for Findings](#creating-rules-for-findings)
  - [Understanding the `deny` Rule](#understanding-the-deny-rule)
  - [Key Concepts for Rule Development](#key-concepts-for-rule-development)
  - [Step-by-Step Guide to Creating a New Rule](#step-by-step-guide-to-creating-a-new-rule)
- [Links](#links)

## Overview
The Weaver Policy Engine has been developed to enhance the management,
evolution, and maintainability of semantic conventions and application
telemetry schemas. It leverages a set of rules or policies to ensure the
coherence and quality of these conventions and schemas over time. This
documentation outlines the implemented features of the Weaver Policy Engine,
highlighting its goals, implementation details, and how it operates.

## Objectives
The primary objective of the Weaver Policy Engine is to automate the
verification of policies related to semantic conventions and telemetry schemas
before the publication of a new version. These policies aim to maintain the
long-term integrity, coherence, and quality of these conventions and schemas.

Example of policies:
- Prohibiting the use of attributes marked as deprecated unless the 'stability'
  field is set to 'deprecated'.
- Disallowing attributes with high cardinality.
- Prohibiting optional attributes as required by some environments.
- Preventing name changes.
- Preventing the removal of attributes from metrics.
- Requiring the inclusion of 'owners' and 'contacts' fields for metrics, spans,
  and traces.

## Policy Engine Features
- **Decoupled Policy Management**: Policies are defined in separate Rego files,
  allowing for easy updates, extensions, and customization.
- **Automated Verification**: Integration into CI/CD pipelines automates the
  policy verification process, enhancing consistency and reliability.
- **Support for OpenTelemetry and Custom Policies**: The engine supports both
  generic OpenTelemetry policies and company-specific policies, offering
  flexibility in policy enforcement.
- **Enhanced Auditability**: By automating policy checks and maintaining
  policies in versioned files, the Weaver Policy Engine improves audit trails and
  compliance tracking.

## Implementation

### Policy Definition and Verification
The Weaver Policy Engine utilizes the '[Rego](https://www.openpolicyagent.org/docs/latest/policy-language/)'
language, popularized by the [Open Policy Agent](https://www.openpolicyagent.org/) (OPA) project,
for expressing and enforcing policies in a declarative manner. Policies are
written in Rego and can be stored in the semantic conventions repository or a
company-specific repository for custom policies. These policies are then applied
by the Weaver tool during various phases of the development process.

The policy verification process involves:
- Reading the semconv files of both the new and previous versions.
- Applying Rego policies to these files to identify findings (can be `violation`, `informational` or `warning`).
- Displaying any detected policy findings, aiding in the resolution before
  publication.

The following diagram illustrates the policy verification process:
![Policy Verification Process](images/policy-verification-process.svg)

## Policy Stages
The Rego package name decides when a policy runs and what it can read:
`input` is what the policy checks, `data` holds extra context such as the
baseline registry.

### v2

| Package | Properties |
|---------|------------|
| `after_resolution` | `input`: [materialized registry](/schemas/semconv-schemas.md#materialized-resolved-schema) |
| `comparison_after_resolution` | `input`: [materialized registry](/schemas/semconv-schemas.md#materialized-resolved-schema)<br>`data`: baseline [materialized registry](/schemas/semconv-schemas.md#materialized-resolved-schema) (`--baseline-registry`) |
| `live_check_advice` | `input`: [sample and the registry definitions it matched](/schemas/live-check.advice-input.v2.json)<br>`data`: [preprocessed registry](/crates/weaver_live_check/README.md#policy-data) plus any `--advice-data` files, same for every sample |

> [!NOTE]
> `before_resolution` policies do not run on v2 registries. With `--v2`, they
> are skipped with a warning. Use `after_resolution` instead.

### v1

| Package | Properties |
|---------|------------|
| `before_resolution` | `input`: one parsed semconv file, always with a `file_format` key: [v1 syntax](/schemas/semconv-syntax.md) (`groups`) or [v2 syntax](/schemas/semconv-syntax.v2.md) (`attributes`, `metrics`, ...) for `definition/2` files |
| `after_resolution` | `input`: resolved registry (`groups`) |
| `comparison_after_resolution` | `input`: resolved registry (`groups`)<br>`data`: baseline resolved registry |
| `live_check_advice` | Same as v2, with v1 resolved definitions |

### Example
The following `after_resolution` rule runs on the materialized v2 registry.

```rego
package after_resolution

import rego.v1

# A stable metric must only have stable attributes.
deny contains finding if {
    some metric in input.registry.metrics
    metric.stability == "stable"
    some attr in metric.attributes
    attr.stability != "stable"
    finding := {
        "id": "stable_metric_with_unstable_attr",
        "context": {"metric": metric.name, "attr": attr.key},
        "message": sprintf("Stable metric '%s' has unstable attribute '%s'.", [metric.name, attr.key]),
        "level": "violation",
        "signal_type": "metric",
        "signal_name": metric.name,
    }
}
```

The following `comparison_after_resolution` rule reads the baseline registry from `data`.

```rego
package comparison_after_resolution

import rego.v1

# A stable metric cannot be removed.
deny contains finding if {
    some old in data.registry.metrics
    old.stability == "stable"
    not metric_exists(old.name)
    finding := {
        "id": "stable_metric_removed",
        "context": {"metric": old.name},
        "message": sprintf("Stable metric '%s' was removed.", [old.name]),
        "level": "violation",
        "signal_type": "metric",
        "signal_name": old.name,
    }
}

metric_exists(name) if {
    some metric in input.registry.metrics
    metric.name == name
}
```

### Usage
To verify policies, the command `weaver registry check` can be invoked with one
or more Rego files as parameters. This allows for the specific context-based
verification of policies against semantic conventions and telemetry schemas.

Pass `--v2` (or set `v2 = true` under `[registry]` in `.weaver.toml`) so policies
receive the v2 materialized registry. Without it, policies on authored definition
files get the v1 resolved registry, even for `definition/2` files. Pre-resolved v2
registries are the exception: they always produce the v2 materialized registry,
with a warning when `--v2` is missing.

Ready-to-use policies (backwards compatibility, naming conventions, stability, entity
associations) live in [opentelemetry-weaver-packages](https://github.com/open-telemetry/opentelemetry-weaver-packages/tree/main/policies/check).
Pass them directly, without copying, as a [virtual directory](/docs/vdir.md):

```sh
weaver registry check --v2 -r ./model --baseline-registry <baseline> \
  -p "https://github.com/open-telemetry/opentelemetry-weaver-packages.git[policies/check/backwards-compatibility]" \
  -p "https://github.com/open-telemetry/opentelemetry-weaver-packages.git[policies/check/naming_conventions]"
```

## The `semconv` Library

Weaver loads `defaults/rego/semconv.rego` into every registry check. It holds
helpers in the `semconv` package that a policy can call. Call them by their full
path, `data.semconv.<name>`, because the `import data.semconv` shorthand does
not work for function calls.

### Entity Associations (v2)

A signal names the entities it belongs to with `entity_associations`. An
association can be a tree. A `one_of` or `all_of` node contains more
associations, and only a leaf names an entity. A leaf gives the entity type and,
in `provenance.source`, the registry that defines it. A leaf with no provenance
names an entity of the registry under check.

An `after_resolution` policy on a v2 registry gets the materialized registry as
`input`, so both the local definitions and those of every dependency are in
reach: `input.dependencies` holds every registry the one under check depends
on, directly or indirectly, keyed by schema url. Two functions read them:

- `entity_refs(association)` returns the set of leaves in an association, or in a
  list of associations. It walks every level of the tree.
- `lookup_entity(ref)` returns the entity definition a leaf names. It reads the
  registry the leaf names, which is often a dependency, because a registry does
  not copy the entities of its dependencies. A leaf names an entity type or the
  id of an entity refinement, and the entity type wins. The result is undefined
  when no registry defines the name.
- `defining_registry(ref)` returns the registry a leaf names, for a policy that
  needs more of it than the one entity.

```rego
deny contains finding if {
	some metric in input.registry.metrics
	some ref in data.semconv.entity_refs(metric.entity_associations)
	entity := data.semconv.lookup_entity(ref)
	entity.stability != "stable"
	finding := {...}
}
```

`tests/v2_check_entities/` holds a working policy and a registry to run it on.

## Creating Rules for Findings

The Weaver Policy Engine allows for the dynamic creation and enforcement of
rules to maintain the integrity and consistency of semantic conventions and
telemetry schemas. By leveraging the Rego language, developers can specify
policies that define what constitutes a finding within these domains. This
section explains how to craft rules for detecting new finding, enhancing the
engine's capability to safeguard the quality and coherence of semantic
conventions and application telemetry schemas.

### Understanding the `deny` Rule

The `deny` rule serves as the cornerstone for defining policy finding. When
the conditions specified within a `deny` rule are met, it indicates a policy
finding. Each `deny` rule must uniquely identify the finding it detects by
producing a descriptive message or a structured object that outlines the nature
of the finding.

### Key Concepts for Rule Development

- **Rule Name**: Rules detecting a finding (e.g. detecting issues or violations)
  must be named `deny`. This is a convention chosen by the Weaver project to
  facilitate the use and management of these policy files.
- **Finding Conditions**: The body of a `deny` rule contains one or more
  conditions that, when true, signal a finding. These conditions can range from
  simple checks, like the presence of a deprecated attribute, to complex validations
  involving multiple components of the semantic conventions or telemetry schemas.
- **Finding Message**: Upon detecting a finding, the rule should generate a
  message or an object that provides detailed information about the finding,
  including an id, the severity level, a human readable description, and
  any other relevant context you would like to attach.

### Step-by-Step Guide to Creating a New Rule

1. **Identify the Finding**: Determine the specific condition or practice that
   should be flagged as a finding. This could be a new policy requirement, a best
   practice, or an identified gap in the current policy enforcement.

2. **Define the Rule Conditions**: Craft a set of conditions that accurately
   capture the criteria for the finding. Utilize the Rego language to express
   these conditions, making use of variables, functions, and operators as necessary.

3. **Construct the Finding Output**: For defining the structure of the finding
   object.

4. **Implement the Rule in Rego**: Write the `deny` rule in Rego, encapsulating
   the conditions and finding output you've defined. Ensure the rule is clearly
   commented and documented to facilitate understanding and maintenance.

5. **Test the Rule**: Before integrating the new rule into the Weaver Policy
   Engine, test it with various input scenarios to ensure it accurately detects
   finding without producing false positives or negatives. A unit test
   framework will be provided to facilitate this process in a future PR.

## Links
- [Rego Language Reference](https://www.openpolicyagent.org/docs/latest/policy-language/).