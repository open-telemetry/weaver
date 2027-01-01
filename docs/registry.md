# Registry

A registry defines telemetry using a schema.

The official OTel Semantic Conventions are defined in a registry located at [open-telemetry/semantic-conventions/model](https://github.com/open-telemetry/semantic-conventions/tree/main/model).

In Weaver CLI commands, configuration files, and manifests, registries are referenced using a [Virtual Directory (`vdir`)](vdir.md) reference, which can point to a local folder or manifest file, a `.zip` or `.tar.gz` archive, a remote HTTP(S) URL, or a Git repository (`source[@refspec][[sub_folder]]`).

## Format

Full V2 reference at [schemas/semconv-syntax.v2.md](/schemas/semconv-syntax.v2.md) (JSON schema: [schemas/semconv.schema.v2.json](/schemas/semconv.schema.v2.json)). For legacy V1 (`groups:`) registries, see [schemas/semconv-syntax.md](/schemas/semconv-syntax.md).

```yaml
# yaml-language-server: $schema=https://raw.githubusercontent.com/open-telemetry/weaver/refs/heads/main/schemas/semconv.schema.v2.json
file_format: definition/2
attributes:
  - key: ...
metrics:
  - name: ...
spans:
  - type: ...
attribute_groups:
  - id: ...
```

#### Metrics

```yaml
file_format: definition/2
metrics:
  - name: container.uptime
    stability: development
    brief: "The time the container has been running."
    instrument: gauge
    unit: s
```

#### Traces

Shared attribute sets are composed with `attribute_groups` and `ref_group` rather than `extends`:

```yaml
file_format: definition/2
attribute_groups:
  - id: attributes.http.client
    visibility: internal
    attributes:
      - ref: server.address
        requirement_level: required

spans:
  - type: http.client
    kind: client
    stability: stable
    brief: "This span represents an outbound HTTP request."
    name:
      note: "{http.request.method}"
    attributes:
      - ref_group: attributes.http.client
      - ref: http.request.method
        requirement_level: required
        sampling_relevant: true
```

#### Attributes

In V2, attributes are defined centrally in the `attributes` section using `key` (they cannot be defined inline on signal definitions):

```yaml
file_format: definition/2
attributes:
  - key: http.request.method
    stability: stable
    brief: "HTTP request method."
    type:
      members:
        - id: get
          value: "GET"
          stability: stable
        - id: head
          value: "HEAD"
          stability: stable
```

Once defined, signals reference attributes by `key` using `ref`:

```yaml
file_format: definition/2
metrics:
  - name: http.server.active_requests
    stability: development
    brief: "Number of active HTTP server requests."
    instrument: updowncounter
    unit: "{request}"
    attributes:
      - ref: http.request.method # defined in attributes above
        requirement_level: required
```
