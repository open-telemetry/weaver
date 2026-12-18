# Define your own telemetry schema

Weaver allows you to specify your application's signals using a telemetry schema
based on the concept of semantic conventions. These telemetry schemas are also
called custom registries. You can define your own signals or reuse the signals
and attributes defined by the OTEL semantic conventions (url).

To define your schema, you must:

- create a directory that will contain your semantic conventions
- add a `manifest.yaml` file (see structure below)
- add semantic convention files describing the signals that your application may
  produce

From there, you can use Weaver commands to check, resolve, generate code and
documentation, or even control your instrumentation with the `live-check`
command.

## `manifest.yaml` file

This manifest file is used to define the metadata of your custom registry and
the dependencies it has on other registries. The manifest file is required for
the `weaver` tool to recognize your custom registry and to resolve it correctly.

```yaml
name: <custom registry name>
description: <an optional description of the custom registry>
schema_url: <base URL where the registry's schema files are hosted>/<version of this custom registry>
dependencies:
  - schema_url: <base URL of the dependency>/<version of the dependency>
    registry_path: <the location of the dependency>
```

The `schema_url` of a dependency is required. It uniquely identifies the
dependency registry and its version, and is what provenance tracking and
version conflict resolution key on. It must follow the OTel schema URL format
and include a version segment.

`registry_path` (a [Virtual Directory (`vdir`)](vdir.md) string) is optional.
Without it, weaver fetches the dependency from its `schema_url`, which must then
serve a publication manifest (`manifest/2.0`), or a `.zip`/`.tar.gz` archive if
the URL ends with that extension. Set `registry_path` when the registry is
hosted elsewhere.

Legacy manifests that identify themselves with `schema_base_url` +
`semconv_version` instead of `schema_url` may still declare a dependency by
`name` + `registry_path`. Such a dependency carries no version, so it cannot be
declared twice, and `weaver registry package` rejects it — give it a
`schema_url` before publishing.

> **Current limitations**:
> - Weaver supports a maximum of 10 registry levels without circular
    dependencies. In practice, this is not a limitation, even for complex
    enterprise environments.

Below is an example of a valid `manifest.yaml` file:

```yaml
name: acme
description: This registry contains the semantic conventions for the Acme vendor.
schema_url: https://acme.com/schemas/0.1.0
dependencies:
  - schema_url: https://opentelemetry.io/schemas/1.40.0
    registry_path: https://github.com/open-telemetry/semantic-conventions@v1.40.0[model]
```

## Semantic conventions files

Semantic conventions are defined in YAML files. OpenTelemetry maintains a
registry of general attributes and signals across many domains, from databases
and messaging to generative AI (see
the [official OTEL semantic conventions](https://opentelemetry.io/docs/specs/semconv/)).

You can define your own semantic conventions or reuse those defined by OTEL. The
example below shows how to define a simple span semantic convention representing
a message sent by a client application.

You can also import existing semantic conventions from other registries, such as
the OTEL semantic conventions, to extend your custom registry.

```yaml
groups:
  - id: span.example_message
    type: span
    stability: development
    brief: This span represents a simple message.
    span_kind: client
    attributes:
      - ref: host.name                 # imported from OTEL semantic conventions
        requirement_level: required    # requirement level redefined locally
      - ref: host.arch                 # imported from OTEL semantic conventions
        requirement_level: required    # requirement level redefined locally

imports:
  metrics:
    - db.*                # import all metrics in the `db` namespace
  entities:
    - gcp.*               # import all entities in the `gcp` namespace
  events:
    - session.start       # import the `session.start` event
```

In the `imports` section, you can specify which metric, event, and entity groups
to import from other registries. You can use a wildcard expression to import all
groups in a namespace or specify individual groups by name.

## Run weaver commands on your schema

To check the validity of your custom registry

```bash
weaver registry check -r <path-to-your-registry>
```

To control the compliance of your instrumentation with your custom registry

```bash
weaver registry live-check --registry <path-to-your-registry>
```

All commands accepting the `-r` or `--registry` parameter can be applied to your
custom registry. It is important to note that some templates are specific to the
OTEL registry. We are working to remove this type of limitation.

The `<path-to-your-registry>` parameter accepts a [Virtual Directory (`vdir`)](vdir.md)
reference, which can be a local directory, a local or remote archive (`.zip`,
`.tar.gz`), a remote file URL (such as a published registry manifest), or a Git
URL. GitHub release asset URLs are also supported and are automatically resolved
via the GitHub API.

It is also possible to use specific Git references, such as a tag, a branch or
even a specific commit, as well as a sub-folder inside a repository or archive,
using the `source[@refspec][[sub_folder]]` syntax. See the
[Virtual Directory (`vdir`) Reference](vdir.md) for the full format, resolution
behavior, and string interpretation priority order.

To download from private sources, configure HTTP authentication per-URL in
`.weaver.toml` with one or more `[[auth]]` entries. Each entry pairs a
`url_prefix` (longest match wins) with a token source — a literal `token`,
a `token_env` variable name, or a `token_command` helper whose first stdout
line is the token:

```toml
[[auth]]
url_prefix    = "https://github.com/"
token_command = ["gh", "auth", "token"]
```

Matching requests are sent with `Authorization: Bearer <token>`. Then:

```bash
weaver registry check \
  -r "https://github.com/org/repo/releases/download/v1.0.0/manifest.yaml"
```

## Overriding dependency schema URLs locally (`.weaver.toml`)

When developing custom registries that depend on upstream registries (e.g., OpenTelemetry semantic conventions), you might want to test against local directory checkouts, forks, or offline archives without modifying the canonical `registry_path` in `manifest.yaml`.

You can configure schema URL overrides in `.weaver.toml` under `[resolve.schema_url_overrides]`:

```toml
[resolve.schema_url_overrides]
# Override an upstream dependency schema URL to point to a local checkout
"https://opentelemetry.io/schemas/1.40.0" = "../semantic-conventions/model"

# Or override to point to a specific Git fork or branch
"https://example.com/schemas/1.0.0" = "https://github.com/my-fork/semconv.git[model]"
```

When Weaver resolves dependencies during commands like `weaver registry check`, `weaver registry generate`, or `weaver registry live-check`, any dependency whose `schema_url` matches an entry in `[resolve.schema_url_overrides]` will be redirected to the specified [Virtual Directory (`vdir`)](vdir.md) location instead of the default location in `manifest.yaml`.
