# Weaver Live Check

Live check is a developer tool for assessing sample telemetry and providing findings for improvement.

> **Dog-fooding**: Live Check uses Weaver's own semantic convention model and template engine to
> define its `finding` schema, generate Rust types and constants, and generate reference
> documentation — all from [`model/live_check.yaml`](model/live_check.yaml). An integration test
> validates the emitted OTLP log records against the model, catching any drift between the
> generated code and the schema. See [Dog-fooding](docs/dog-fooding.md) for details.

A Semantic Convention `Registry` is loaded for comparison with samples. `Ingesters` transform various input formats and sources into intermediary representations to be assessed by `Advisors`. The `PolicyFinding` produced is transformed via jinja templates to the required output format for downstream consumption.

```mermaid
flowchart LR
    subgraph Inputs
        file["File"]
        stdin["stdin"]
        otlp["OTLP"]
    end

    subgraph Core["Processing"]
        registry["Registry"]
        ingesters["Ingesters"]

        subgraph advisors["Advisors"]
            builtin["Builtin"]

            subgraph external["External"]
                otel["Otel"]
                custom["Custom"]
            end
        end
    end

    subgraph Outputs
        advice["Advice"]
        templates["Jinja Templates"]
        output["Output Format"]
    end

    file --> ingesters
    stdin --> ingesters
    otlp --> ingesters

    registry -- "Loaded for comparison" --> advisors
    ingesters -- "Intermediary representations" --> advisors

    builtin --> advice
    external --> advice

    advice --> templates
    templates -- "Transformed to" --> output
```

## Ingesters

Sample data can have various levels of detail; from a simple list of attribute names, to a full OTLP signal structure. This data can come from different sources: files, stdin, OTLP. Therefore you need to choose the appropriate `Ingester` for your job by setting two parameters: `--input-source`, `--input-format`

| Input Source   | Input Format |                                                         |
| -------------- | ------------ | ------------------------------------------------------- |
| `otlp`         | N/A          | OTLP signals (default)                                  |
| &lt;file path> | `text`       | Text file with attribute names or name=value pairs      |
| `stdin`        | `text`       | Standard input with attribute names or name=value pairs |
| &lt;file path> | `json`       | JSON file with an array of samples                      |
| `stdin`        | `json`       | Standard input with a JSON array of samples             |

Some `Ingesters`, like `stdin` and `otlp`, can stream the input data so you receive output at the command line as it comes in. This is really useful in live debugging sessions allowing you to breakpoint, step through your code and see live assessment as the data is received in Weaver.

### OTLP

OTLP live-check is particularly useful in CI/CD pipelines to evaluate the quality of instrumentation observed from all unit tests, integration tests and so on.

This `Ingester` starts an OTLP listener and streams each received OTLP message to the `Advisors`. The currently supported stop conditions are: CTRL+C (SIGINT), SIGHUP, the HTTP /stop endpoint, and a maximum duration of no OTLP message reception. See the usage examples later in this document.

The admin port serves a small HTTP API, described in [Driving live-check over HTTP](docs/http-api.md):

- `GET /health`: `200` once the listener is up.
- `POST /stop`: stops receiving and returns once the report is ready, as `{"state":"stopped","report":true|false}`. `report` is `true` when `--output=http` is set.
- `GET /report`: the report, with `--output=http`. `409` while still receiving, or once the process is shutting down.
- `POST /shutdown`: ends the process. Stops the run first if it is still receiving.

Options for OTLP ingest:

- `--otlp-grpc-address`: Address the gRPC OTLP listener binds to. Defaults to `127.0.0.1` (loopback only); set it to a specific interface address, or to `0.0.0.0` to listen on all of them. The HTTP OTLP listener and the admin listener bind to the same address.
- `--otlp-grpc-port`: Port used by the gRPC OTLP listener. Defaults to `4317`. `0` picks a free port, which the startup log reports.
- `--otlp-http-port`: Port used by the HTTP OTLP listener. Defaults to `4318`. `0` picks a free port, which the startup log reports. It accepts uncompressed binary protobuf (`http/protobuf`) on `/v1/traces`, `/v1/metrics`, `/v1/logs` and `/v1development/profiles`; JSON and gzip bodies get `415`.
- `--admin-port`: Port used by the HTTP admin port (endpoints: /health, /stop, /report, /shutdown). Must differ from the OTLP ports.
- `--inactivity-timeout`: Max inactivity time in seconds before stopping the listener. Ignored with `--output=http`, where the client stops the run.

## Matchers

Before live-check can check a sample, it has to pair the sample with a signal in the registry. A metric has its name and an event has its `event_name`, so those resolve themselves. A span name is free-form and a resource is a bare set of attributes, so nothing in them says which definition they belong to.

A matcher supplies that missing identifier. You describe a signature that your telemetry has, and you name the signal, or the attribute groups, to compare a matching sample with:

```toml
[[live-check.matchers]]
id = "match.checkout"
sample_type = "span"
when = '"myapp.checkout.id" in attributes'
signal = "myapp.checkout"
attribute_groups = ["myapp.common"]
```

`when` is a [CEL](https://cel.dev) expression. Live-check compiles it at startup. A matcher never changes the checks themselves. It only decides what a sample is compared with. Matchers need a v2 registry.

`attribute_groups` names the attributes that are _permitted_ on the sample. They are checked against their definitions, but an attribute missing from the sample is not reported. Use `strict_attribute_groups` for a group whose requirement levels must be enforced.

See [Matchers](docs/matchers.md) for the guide: worked examples for each sample type, the expression variables, the resolution order and the diagnostics.

## Advisors

Sample entities are assessed by the set of `Advisors` and augmented with `Advice`. Built-ins check for fundamental compliance with the `Registry` supplied, for example `missing_attribute` and `type_mismatch`.

Beyond the fundamentals, external `Advisors` can be defined in Rego policies. The OpenTelemetry Semantic Conventions rules are included out-of-the-box by default. They report:

- `missing_namespace`, `invalid_format`, `illegal_namespace`, `extends_namespace`: attribute and metric names that don't follow the naming rules.
- `span_status_ok`: a span with status `ok`, which is not recommended for generic instrumentations.
- `error_type_status_mismatch`: a span with `error.type` whose status is not `error`, or with status `error` and no `error.type`.

These default policies can be overridden at the command line with your own.

### PolicyFinding

As mentioned, a list of `PolicyFinding` is returned in the report for each sample entity. The snippet below shows `PolicyFinding` from one `Advisor`, a builtin providing `missing_attribute`. The fields of `PolicyFinding` are intended to be used like so:

- `level`: _string_ - one of `violation`, `improvement` or `information` with that order of precedence. Weaver will return with a non-zero exit-code if there is any `violation` in the report.
- `id`: _string_ - a simple machine readable string to group findings of a particular kind or type.
- `signal_type`: _string_ - a type of the signal for which the finding is reported: `metric`, `span`, `log` or `resource`
- `signal_name`: _string_ - a name of the signal for which the finding is reported: metric name, event name, or the span type for a span that reports one and the span name otherwise
- `context`: _any_ - a map that describes details about the finding in a structured way,
  for example `{ "attribute_key": "foo.bar", "attribute_value": "bar" }`.
- `message`: _string_ - verbose string describing the finding. It contains the same details as `context` but
  is formatted and human-readable.

```json
{
  "live_check_result": {
    "all_advice": [
      {
        "level": "violation",
        "id": "missing_attribute",
        "message": "Attribute `hello` does not exist in the registry.",
        "context": { "attribute_key": "hello" },
        "signal_name": "http.client.request.duration",
        "signal_type": "metric"
      }
    ],
    "highest_advice_level": "violation"
  },
  "name": "hello",
  "type": "string",
  "value": "world"
}
```

> **Note**
> The `live_check_result` object augments the sample entity at the pertinent level in the structure. If the structure is `metric`->`[number_data_point]`->`[attribute]`, finding should be given at the `number_data_point` level for, say, required attributes that have not been supplied. Whereas, an attribute finding, like `missing_attribute` in the JSON above, is given at the attribute level.

### Custom advisors

Use the `--advice-policies` command line option to provide a path to a directory or [virtual directory (`vdir`)](/docs/vdir.md) (such as a Git repository or archive) containing Rego policies with the `live_check_advice` package name. The option can be given more than once, and all the policies are loaded together. Custom policies replace the built-in ones; add `--advice-policies builtin://otel.rego` to keep the built-in policies as well. Here's a very simple example that rejects any attribute name containing the string "test":

```rego
package live_check_advice

import rego.v1

# checks attribute name contains the word "test"
deny contains make_finding(id, level, context, message) if {
	input.sample.attribute
	contains(input.sample.attribute.name, "test")
	id := "contains_test"
	level := "violation"
	context := {
		"attribute_key": input.sample.attribute.name
	}
	message := sprintf("Attribute name must not contain 'test', but was '%s'", [input.sample.attribute.name])
}

make_finding(id, level, context, message) := {
  "id": id,
  "level": level,
  "value": value,
  "message": message,
}
```

The built-in helpers `make_advice` and `make_advice_with_signal_info` are in the `live_check_advice.builtin` package, which is always loaded. A policy can define its own helpers, as above, or use the built-in ones:

```rego
package live_check_advice

import rego.v1
import data.live_check_advice.builtin

deny contains builtin.make_advice("contains_test", "violation", {}, "Attribute name must not contain 'test'") if {
	contains(input.sample.attribute.name, "test")
}
```

> **Warning**
> Every policy shares the `live_check_advice` package, so a function defined in two files is one function with two definitions. When the definitions differ, policy evaluation fails, and when the files come from different `--advice-policies` sources, live-check panics. Define each helper in one file only, or give it a unique name or its own package.

The [v2 `input` JSON schema](/schemas/live-check.advice-input.v2.json) defines every field of `input`, except the `attributes_by_key` and `filtered_attributes_by_key` maps below. Generate it with `weaver registry json-schema -j live-check-advice-input-v2`, or `-j live-check-advice-input` for a v1 registry.

`input.sample` contains the sample entity for assessment wrapped in a type e.g. `input.sample.attribute` or `input.sample.span`.

`input.resource` contains the resource associated with the signal being assessed, or `null` when no resource is available.

`input.instrumentation_scope` contains the instrumentation scope associated with the signal being assessed, or `null` when no scope is available. When present, it includes `name`, `version`, `schema_url`, `attributes`, and `dropped_attributes_count`.

Every `attributes` list in `input.sample`, `input.resource` and `input.instrumentation_scope` has an `attributes_by_key` map next to it, from attribute key to value. This includes the lists on span events, span links and data points. An exemplar has `filtered_attributes_by_key`. Use the map to read one attribute without a search of the list:

```rego
input.sample.span.attributes_by_key["error.type"] == "timeout"
```

The maps exist only in the policy input. They are not in the report.

`input.registry_attribute`, when present, contains the matching attribute definition from the supplied registry. For a v2 registry it is a [materialized](/schemas/semconv-schemas.md#materialized-resolved-schema) base attribute definition, taken from the matched signal, attribute groups, or top-level registry attributes, including dependencies. Because it is the base definition, signal-level fields such as `requirement_level` are not present. For a v1 registry it is a resolved attribute.

`input.registry_group`, when present, contains the matching group definition from the supplied registry. For a v2 registry it is a [materialized](/schemas/semconv-schemas.md#materialized-resolved-schema) metric, span or event, or the refinement a [matcher](docs/matchers.md#refinements) names, which `input.registry_attribute` then also comes from. For a v1 registry it is a resolved group.

#### Policy `data`

`data` contains a structure derived from the supplied `Registry`. A jq preprocessor takes the `Registry` (and maps for attributes and templates) to produce the `data` for the policy. With `search_all_attributes`, the attribute and template maps also hold the attributes of every dependency of a v2 registry. If the jq is simply `.` this will passthrough as-is. Preprocessing is used to improve Rego performance and to simplify policy definitions. With this model `data` is processed once whereas the Rego policy runs for every sample entity as it arrives in the stream.

The default preprocessor produces these keys. A custom `--advice-preprocessor` replaces them with its own output.

- `data.attributes_set`: every attribute name in the registry, as a map from name to `true`. With `search_all_attributes`, it also holds the attribute names of every dependency of a v2 registry.
- `data.deprecated_attributes_set`: the deprecated subset of those names, in the same shape.
- `data.templates_set`: every template attribute name, in the same shape, including the dependencies' with `search_all_attributes`.
- `data.namespaces_to_check_set`: every namespace prefix derived from the attribute names, in the same shape.
- `data.schema_url`: the schema url of the registry under check. `null` for a v1 registry.
- `data.entities`: the entity definitions, keyed by the schema url of the registry that defines them, and then by entity type or refinement id. Empty for a v1 registry.

A signal declares the entities it belongs to with `entity_associations`, and an entity may be defined in a dependency rather than in the registry under check, so its definition is not in the input. Each association leaf holds the entity type and the provenance of the definition, which is the pair `data.entities` is keyed by, so a policy reads one definition rather than searching for it by name:

```rego
some assoc in input.registry_group.entity_associations

# A leaf omits its provenance when the registry under check defines the entity.
source := object.get(assoc, ["provenance", "source"], data.schema_url)
entity := data.entities[source][assoc.type]
```

An element of `entity_associations` can also be a `one_of` or `all_of` group rather than a direct reference. A group has no `type`, so a policy that must cover those walks the tree itself. `data/policies/entity_advice/entities.rego` is a complete example of reading an entity definition.

To override the default Otel jq preprocessor provide a path to the jq file through the `--advice-preprocessor` option.

## Project Configuration (`.weaver.toml`)

All `live-check` CLI flags can also be set in a `.weaver.toml` file at the root of your project. Weaver discovers it by walking up from the current working directory, or you can specify a path directly with `--config <path>`. CLI flags always take precedence over config values; config values take precedence over hardcoded defaults.

A JSON Schema can be generated for IDE support (autocomplete, validation):

```sh
weaver registry json-schema --json-schema weaver-config -o weaver-config.schema.json
```

### Live-check settings

```toml
[live-check]
input_source = "otlp"
input_format = "json"
format = "ansi"
templates = "live_check_templates"
no_stream = false
no_stats = false
fail_on = "violation"  # violation | improvement | information | none
output = "reports"
advice_policies = ["builtin://otel.rego", "policies"]
advice_preprocessor = "preprocessor.jq"

[live-check.otlp]
grpc_address = "127.0.0.1"
grpc_port = 4317
http_port = 4318
admin_port = 4320
inactivity_timeout = 10

[live-check.emit]
otlp_logs = false
otlp_logs_endpoint = "http://localhost:4317"
otlp_logs_stdout = false
```

Every key is optional: omit anything you want to leave at its default (or set on the CLI).

`search_all_attributes` and the `[[live-check.matchers]]` array also go in this section. See [Matchers](docs/matchers.md).

### Finding filters

Filters drop findings entirely. Use `exclude` to drop by ID, `min_level` to drop findings below a threshold, and `exclude_samples` to drop all findings for specific sample names. A filter without `signal_type` applies globally; one with `signal_type` applies only to that signal type. `sample_names` further scopes a filter — like `signal_type`, but by sample name. Both `exclude_samples` and `sample_names` support glob wildcards (e.g. `"http.*"`).

```toml
# Drop deprecated and missing_namespace findings, and anything below improvement
[[live-check.finding_filters]]
exclude = ["deprecated", "missing_namespace"]
min_level = "improvement"

# Additionally drop not_stable findings, but only for spans
[[live-check.finding_filters]]
signal_type = "span"
exclude = ["not_stable"]

# Suppress all findings for these attribute names (wildcards supported)
[[live-check.finding_filters]]
exclude_samples = ["trace.parent_id", "trace.span_id", "trace.trace_id"]

# Drop illegal_namespace only for these specific attributes — the same
# advice on any other attribute still surfaces as a finding
[[live-check.finding_filters]]
exclude = ["illegal_namespace"]
sample_names = ["server.address", "server.port", "client.address", "client.port"]
```

The `exclude_samples` and `sample_names` fields match by sample name: attribute key for attributes, span name for spans, metric name for metrics, event name for logs, and span event name for span events. They can be combined with other filter fields, for example scoping to a specific `signal_type`.

### Finding level overrides

`[[live-check.finding_level_overrides]]` changes a finding's `level` instead of dropping it, so it continues through the report at the new severity. It's scoped the same way as finding filters — optional `signal_type` and `sample_names` (wildcards supported) — plus `ids` to pick which finding IDs it applies to (omit `ids` to apply to any finding ID within scope).

Level overrides are applied before finding filters, so a `min_level` filter evaluated afterwards sees the overridden level rather than the original one.

Note that `signal_type` scopes by the _parent_ signal, not by what the finding is about — an attribute finding like `undefined_enum_variant` (which only ever fires on attribute values) still reports the `signal_type` of the span/metric/log/resource that attribute belongs to.

```toml
# undefined_enum_variant is information by default; treat it as a violation everywhere
[[live-check.finding_level_overrides]]
ids = ["undefined_enum_variant"]
level = "violation"

# ...or only for a specific set of attributes on spans
[[live-check.finding_level_overrides]]
ids = ["undefined_enum_variant"]
level = "violation"
signal_type = "span"
sample_names = ["http.*"]
```

### Coverage

`registry_coverage` in the [statistics](#statistics) is the fraction of the names the registry declares that the samples used: attributes, metrics and events, and for a v2 registry also spans and the refinements of metrics, events and spans. Against a large registry a focused test uses only a small part of it, so `[live-check.coverage]` sets which names are counted:

```toml
[live-check.coverage]
include = ["http.*", "url.*"]     # count only these names; empty counts every name
exclude = ["http.response.*"]     # then leave these out
fail_below = 0.8                  # exit non-zero when coverage is below this fraction
```

`include` and `exclude` match attribute keys, metric names, event names, span types and refinement ids, and support glob wildcards. They change only what `registry_coverage` counts; samples outside the scope are still checked.

`fail_below` can also be set with `--fail-on-coverage-below`. When the coverage is below it, live-check exits non-zero and lists the names that were not seen. `fail_below = 1.0` requires every name in scope to be seen at least once.

The coverage settings need a v2 registry, and `fail_below` needs statistics, so it cannot be used with `no_stats`.

## Output

The output follows existing Weaver paradigms providing overridable jinja template based processing alongside builtin standard formats.

By default the output is streamed (when available) to an `ansi` template. Use the `--format` option to pick one of the builtin standard formats: `json`, `jsonl` and `yaml` or a template name. To override streaming and only produce a report when the input is closed, use `--no-stream`. Streaming is automatically disabled if your `--output` is a path to a directory; by default, output is printed to stdout.

Set `--output=http` to serve the report over the admin API instead of writing it:

1. `POST /stop` ends the run and returns once the report is ready.
2. `GET /report` returns the report, as often as you like.
3. `POST /shutdown` ends the process.

The process stays up until step 3, so a client can read a large report at its own pace. See [Driving live-check over HTTP](docs/http-api.md) for the sequence diagram and a worked script. In this mode the client owns the run: `--inactivity-timeout` is ignored (with a warning if set) and weaver never stops or exits on its own. A signal still stops the run, and a second signal ends the process. The report is only ever served from `/report`; if the process exits before anyone reads it, the report is gone.

To provide your own custom templates use the `--templates` option.

As mentioned, the exit-code is set non-zero if any `violation` finding is provided in the output. This can be used in tests and/or CI to fail builds for example.

### OTLP context in reports

When live check receives OTLP, it records the full telemetry fields on the
corresponding live-check samples in the report:

```sh
weaver registry live-check --format json --output ./outdir
```

Spans include `type` (when the OTLP span sets it), `trace_id`, `span_id`,
`parent_span_id`, `trace_state`, `start_time`, and `end_time`. Span events include `timestamp`, span links
include their linked `trace_id` and `span_id`, logs include their trace and
span IDs plus `timestamp`, and metric data points include `start_time` and
`end_time`. Timestamps use RFC 3339 format.

Resource and instrumentation-scope data is emitted as `resource` and
`instrumentation_scope` samples before the signals that share it, rather than
being repeated on every span, log, or metric. The serialized signal samples do
not contain a separate reference to those entries, so consumers that need this
provenance must retain that ordering and grouping.

This is Weaver's live-check report format (JSON, YAML, or JSON Lines), not
OTLP JSON or OTLP protobuf, and it is not directly ingestible by an OTLP
backend. It is intended to supplement validation findings with enough source
context for report consumers. To inspect findings in a standard OpenTelemetry
backend, enable [`OTLP Log Record Emission`](#otlp-log-record-emission), which
emits the findings themselves as OTLP log records.

### Statistics

A statistics entity is produced when the input is closed like this snippet:

```json
{
  "advice_level_counts": {
    "improvement": 3,
    "information": 2,
    "violation": 11
  },
  "advice_type_counts": {
    "extends_namespace": 2,
    "illegal_namespace": 1,
    "invalid_format": 2,
    "missing_attribute": 7,
    "missing_namespace": 2,
    "stability": 1,
    "type_mismatch": 1
  },
  "highest_advice_level_counts": {
    "improvement": 1,
    "violation": 8
  },
  "no_advice_count": 6,
  "registry_coverage": 0.007005253806710243,
  "seen_non_registry_attributes": {
    "TaskId": 1,
    "http.request.extension": 1,
    ...
  },
  "seen_registry_attributes": {
    "android.app.state": 0,
    "android.os.api_level": 0,
    ...
  },
  "total_advisories": 16,
  "total_entities": 15,
  "total_entities_by_type": {
    "attribute": 11,
    "resource": 1,
    "span": 1,
    "span_event": 2
  }
}
```

These should be self-explanatory, but:

- `highest_advice_level_counts` is a per advice level count of the highest advice level given to each sample
- `no_advice_count` is the number of samples that received no advice
- `seen_registry_attributes` is a record of how many times each attribute in the registry was seen in the samples
- `seen_non_registry_attributes` is a record of how many times each non-registry attribute was seen in the samples
- `seen_registry_metrics` is a record of how many times each metric in the registry was seen in the samples. For a v2 registry it also holds each metric refinement, by id. A refinement counts only when a [matcher](docs/matchers.md#refinements) names it, and that sample counts toward its base metric too. The same applies to event and span refinements in `seen_registry_events` and `seen_registry_spans`
- `seen_non_registry_metrics` is a record of how many times each non-registry metric was seen in the samples
- `seen_registry_events` is a record of how many times each event in the registry was seen in the samples. Only logs count toward events; span events do not (see [Matchers](docs/matchers.md#what-signal-can-name))
- `seen_non_registry_events` is a record of how many times each non-registry event was seen in the samples
- `seen_registry_spans` is a record of how many samples matched each span in the registry. A span counts when it reports that span's `type`, or when a [matcher](docs/matchers.md) names the span as the `signal`. v2 registries only
- `seen_non_registry_spans` is a record of how many spans reported each span `type` that is not in the registry, when no matcher named a signal for them. Omitted when there are none
- `registry_coverage` is the fraction of seen registry entities over the total registry entities. [Coverage](#coverage) settings limit which entities are counted

This could be parsed for a more sophisticated way to determine pass/fail in CI for example.

## OTLP Log Record Emission

In addition to the output formats, live check can emit policy findings as OTLP log records. This enables real-time monitoring and analysis of semantic convention validation results through OpenTelemetry observability backends.

### Enabling OTLP Emission

Use the `--emit-otlp-logs` flag to enable OTLP log record emission:

```sh
weaver registry live-check --emit-otlp-logs
```

By default, log records are sent via gRPC to `http://localhost:4317`. You can customize the endpoint:

```sh
weaver registry live-check --emit-otlp-logs --otlp-logs-endpoint http://my-collector:4317
```

When the endpoint is not set with `--otlp-logs-endpoint` or in `.weaver.toml`, the standard
`OTEL_EXPORTER_OTLP_LOGS_ENDPOINT` and then `OTEL_EXPORTER_OTLP_ENDPOINT` variables apply.

With `--input-source otlp`, the default endpoint is live-check's own listener. Each finding
would come back as a new sample, so live-check stops at startup when the endpoint is its own
listener. Send the findings to a different receiver.

For debugging, you can emit to stdout instead:

```sh
weaver registry live-check --emit-otlp-logs --otlp-logs-stdout
```

### Log Record Structure

> For the full auto-generated reference of finding attributes, enum values, and the event schema,
> see [docs/finding.md](docs/finding.md).

Each policy finding is emitted as an OTLP log record with the following structure:

**Body**: The finding message (e.g., "Required attribute 'server.address' is not present.")

**Severity**:

- `Error` (17) for `violation` level findings
- `Warn` (13) for `improvement` level findings
- `Info` (9) for `information` level findings

**Event Name**: `weaver.live_check.finding`

**Resource Attributes**:

- `service.name`: set by OTEL_SERVICE_NAME or OTEL_RESOURCE_ATTRIBUTES environment variables, defaulting to `weaver`

**Log Attributes**:

- `weaver.finding.id`: Finding type identifier (e.g., "required_attribute_not_present")
- `weaver.finding.level`: Finding level as string ("violation", "improvement", "information")
- `weaver.finding.context.<key>`: Key-value pairs provided in the context. Each pair is recorded as a single attribute.
- `weaver.finding.sample.type`: Sample type (e.g., "attribute", "span", "metric")
- `weaver.finding.signal.type`: Signal type (e.g., "span", "metric", "log")
- `weaver.finding.signal.name`: Signal name (e.g., event name or metric name)
- `weaver.finding.resource.attribute.<key>`: Resource attributes from the original telemetry source that produced the finding

## Continuous Running Sessions

For long-running live-check sessions (for example, in a staging environment), there are a few settings to consider:

- `--inactivity-timeout=0`: If this is set to zero then weaver never times out.
- `--output=none`: If this is set to none then no template engine is loaded and nothing is rendered out to the console or files.
- `--no-stats`: If this is set then statistics are not accumulated over the running time of live-check which has the potential to otherwise store a lot of info in memory. Only the highest finding level is kept, so `--fail-on` still sets the exit code.

## Usage examples

Default operation. Receive OTLP requests and output findings as it arrives. Useful for debugging an application to check for telemetry problems as you step through your code. (ctrl-c to exit, or wait for the timeout)

```sh
weaver registry live-check
```

CI/CD - create a JSON report

```sh
weaver registry live-check --format json --output ./outdir &
LIVE_CHECK_PID=$!
sleep 3
# Run the code under test here.
kill -HUP $LIVE_CHECK_PID
wait $LIVE_CHECK_PID
# Check the exit code and/or parse the JSON in outdir
```

Read a json file

```sh
weaver registry live-check --input-source crates/weaver_live_check/data/span.json
```

Pipe a list of attribute names or name=value pairs

```sh
cat attributes.txt | weaver registry live-check --input-source stdin --input-format text
```

Or a redirect

```sh
weaver registry live-check --input-source stdin --input-format text < attributes.txt
```

Or a here-doc

```sh
weaver registry live-check --input-source stdin --input-format text << EOF
code.function
thing.blah
EOF
```

Or enter text at the prompt, an empty line will exit

```sh
weaver registry live-check --input-source stdin --input-format text
code.line.number=42
```

Using `emit` for a round-trip test:

```sh
weaver registry live-check --output ./outdir &
LIVE_CHECK_PID=$!
sleep 3
weaver registry emit --skip-policies
kill -HUP $LIVE_CHECK_PID
wait $LIVE_CHECK_PID
```

## Loading Additional Rego Data

You can load additional JSON/YAML files (e.g. schemas, configuration mapping) into OPA `data` namespace using the `--advice-data` flag,
or the corresponding `advice_data` property under the `[live-check]` section in the `.weaver.toml` config file:

```toml
["live-check"]
advice_data = "schemas/**/*.json"
```

Files are nested under `data` using their relative path inside the glob pattern base directory. Other file extensions are ignored.

For example, if you run:

```sh
weaver registry live-check --advice-data "schemas/**/*.json"
```

And you have the file `schemas/user.json` with the following content:

```json
{
  "allowed_ids": ["usr_123", "usr_456"]
}
```

It will be parsed and loaded into the OPA engine under the `data.user` path:

- `data.user.allowed_ids` => `["usr_123", "usr_456"]`

You can then write a Rego rule to check whether the incoming telemetry attribute matches one of the allowed IDs:

```rego
package live_check_advice

import rego.v1

deny contains make_advice(advice_type, advice_level, advice_context, message) if {
    attr := input.sample.attribute
    attr.name == "user.id"

    # Check if the incoming attribute value is not in the allowed list
    not attr.value in data.user.allowed_ids

    advice_type := "invalid_user_id"
    advice_level := "violation"
    advice_context := {
        "attribute_key": attr.name,
        "attribute_value": attr.value,
        "allowed_ids": data.user.allowed_ids
    }
    message := sprintf("User ID '%s' is not in the allowed list: %v", [attr.value, data.user.allowed_ids])
}
```
