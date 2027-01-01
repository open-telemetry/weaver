# Changelog

All notable changes to this project will be documented in this file.

# Unreleased

- report registry loading diagnostics from `weaver registry mcp`. Fixes [#1917](https://github.com/open-telemetry/weaver/issues/1917) - ([#1985](https://github.com/open-telemetry/weaver/pull/1985) by @kccrcodes)
- Represent `file_format` values as a `FileFormat` struct (kind, major and minor) instead of string constants. `definition/1.<minor>` is now accepted as v1, matching how #2036 treats v2. Minors with leading zeros (e.g. `definition/2.01`) are now rejected, as in SemVer. - ([#1989](https://github.com/open-telemetry/weaver/pull/1989) by @agarvin-nr)
- Accept any `1.x` minor version of `definition` file format, matching `2.x` - ([#1989](https://github.com/open-telemetry/weaver/pull/1989) by @agarvin-nr)
- v2: accept any `2.x` minor version of `definition`, `definition_manifest` and `manifest` file formats (e.g. `definition/2.1`) - ([#2036](https://github.com/open-telemetry/weaver/pull/2036) by @lmolkova)

- Live-check matcher `signal` takes a signal id, so it can name a v2 metric, event or span refinement: samples are then checked against the refinement's attributes and requirement levels instead of the base signal's. Fixes [#1921](https://github.com/open-telemetry/weaver/issues/1921) - ([#2025](https://github.com/open-telemetry/weaver/pull/2025) by @jerbly)
- 💥 BREAKING CHANGE 💥 Live-check counts v2 metric, event and span refinements in `registry_coverage` by id, seen when a matcher names them, so coverage and `fail_below` for a registry with refinements are lower until matchers name them or `[live-check.coverage]` excludes them. ([#2025](https://github.com/open-telemetry/weaver/pull/2025) by @jerbly)
- Report a missing local registry folder or archive as not found and, for a relative path, include the absolute path it was expanded to. - ([#1598](https://github.com/open-telemetry/weaver/pull/1598) by @ANcpLua)
- 💥 BREAKING CHANGE 💥 v2: native resolution uses refinement ids and `ref`s as written; a leading `metric.`, `span.`, `event.`, or `entity.` is no longer stripped. The legacy path, including v1 output, is unchanged. Related to [#2008](https://github.com/open-telemetry/weaver/issues/2008) - ([#2011](https://github.com/open-telemetry/weaver/pull/2011) by @lmolkova)
- Add built-in `json` and `yaml` targets to `weaver registry generate` to emit the resolved v1 or v2 registry, matching `weaver registry resolve --format` output. Local target templates take precedence. Use `--stdout` for built-in output or write `resolved_registry.<ext>` to the output directory. Fixes [#1788](https://github.com/open-telemetry/weaver/issues/1788)

# [0.30.0] - 2026-12-18

- Confine `weaver_forge` generated output file paths within the configured output directory, rejecting paths or symlinks that resolve outside the output directory while allowing relative `..` segments that stay within it. ([#1997](https://github.com/open-telemetry/weaver/pull/1997) by @jsuereth)
- v2 definition (`definition/2`), definition manifest, publication manifest, resolved, and materialized schemas are now release candidates. Weaver no longer warns that `definition/2` is not yet stable. ([#2016](https://github.com/open-telemetry/weaver/pull/2016) by @lmolkova)
  - 💥 BREAKING CHANGE 💥 (`weaver_semconv` library API) Remove `Error::UnstableFileFormat`.
- 💥 BREAKING CHANGE 💥 v2: disallow refining another refinement (locally or across dependencies); resolution now fails with `InvalidRefinement`. The v1 resolution path is unchanged. Fixes [#1590](https://github.com/open-telemetry/weaver/issues/1590) - ([#2020](https://github.com/open-telemetry/weaver/pull/2020) by @lmolkova)
- Load a dependency without `registry_path` from its `schema_url` publication manifest instead of failing with an unsupported archive error. ([#2013](https://github.com/open-telemetry/weaver/pull/2013) by @lmolkova)
- 💥 BREAKING CHANGE 💥 v2: remove signal-level `requirement_level` from metrics, spans, events and entities, along with the missing-requirement-level warning. It's still accepted in definitions (including undocumented group-level `requirement_level` in v1) and published resolved schemas, ignored with a warning (an error with `--future`). Templates and policies no longer see it on signals; use annotations (e.g. `annotations: { advisory: { opt_in: true } }`) until the spec settles. Attribute `requirement_level` is unchanged. Fixes [#1955](https://github.com/open-telemetry/weaver/issues/1955) - ([#2014](https://github.com/open-telemetry/weaver/pull/2014) by @lmolkova)
- 💥 BREAKING CHANGE 💥 v2: `ref_group` referencing a span, metric, or event fails with `SignalRefGroup` instead of a deprecation warning. Fixes [#1931](https://github.com/open-telemetry/weaver/issues/1931) - ([#2007](https://github.com/open-telemetry/weaver/pull/2007) by @lmolkova)
- v2 diagnostics identify definitions by `signal_type` and `signal_name`, and attributes by `attribute_key`, instead of v1-style group ids. - ([#2012](https://github.com/open-telemetry/weaver/pull/2012) by @lmolkova)
- 💥 BREAKING CHANGE 💥 Set a configurable `4 MiB` default OTLP message size limit for both OTLP/gRPC (decoding and encoding) and OTLP/HTTP (request body limit, lowered from `20 MiB`) across the logs, metrics, traces, and profiles receivers. Configure via `[live-check.otlp].max_message_size` or `[infer.otlp].max_message_size` in `.weaver.toml` (accepting integer bytes, size units, or `"unlimited"` / `"none"` / `0` to disable). ([#1995](https://github.com/open-telemetry/weaver/pull/1995) by @jsuereth)
- `registry update-markdown` now warns with the file and line when a comment looks like a snippet marker but cannot be parsed. Fixes [#501](https://github.com/open-telemetry/weaver/issues/501) - ([#1889](https://github.com/open-telemetry/weaver/pull/1889) by @adityareddy-dev)
- Fix the Prometheus unit suffix for `TiBy`, which read `tibibytes`, to `tebibytes`, and add `kBy` as `kilobytes`, following the unit table of the Prometheus compatibility spec. Names generated for `TiBy` change. Fixes [#1892](https://github.com/open-telemetry/weaver/issues/1892) - ([#1899](https://github.com/open-telemetry/weaver/pull/1899) by @chrikrah)
- 💥 BREAKING CHANGE 💥 On Windows, weaver now takes the home directory (used for `~/.weaver`) from `USERPROFILE` when it's set. ([#1970](https://github.com/open-telemetry/weaver/pull/1970) by @lmolkova)
- 💥 BREAKING CHANGE 💥 v2: `examples` must be an array in v2 definitions, resolved schemas, and materialized schemas; v1 scalar examples normalize to single-element arrays on conversion. ([#1993](https://github.com/open-telemetry/weaver/pull/1993) by @lmolkova)
- Memoize dependency DAG loading and cap propagated dependency warnings (default `10000`). Configure with `--max-dependency-warnings` or `[registry].max_dependency_warnings`; use `unlimited` or `0` to disable. ([#1966](https://github.com/open-telemetry/weaver/pull/1966) by @jsuereth)
- Enforce a configurable execution time limit on Rego policy evaluation (default `30s`). Configure with `--policy-timeout` or `[policy].timeout`; use `unlimited`, `none`, or `0` to disable. ([#1964](https://github.com/open-telemetry/weaver/pull/1964) by @jsuereth)
- Limit the size of semantic convention YAML files read by weaver (default `64MiB`). Configure with `--max-yaml-file-size` or `[registry].max_yaml_file_size`; use `unlimited` or `0` to disable. ([#1965](https://github.com/open-telemetry/weaver/pull/1965) by @jsuereth)
- Fix the Prometheus name filters keeping a non-ASCII letter that comes before the first character they replace. Names holding a non-ASCII letter now sanitize each such character to `_` (`naïve.x` gives `na_ve_x`, was `naïve_x`). Fixes [#1893](https://github.com/open-telemetry/weaver/issues/1893) - ([#1894](https://github.com/open-telemetry/weaver/pull/1894) by @chrikrah)
- Update vendored OTLP protos to v1.12.0. Live check now records the OTLP span `type` (development) on span samples, so custom policies can read it. ([#1978](https://github.com/open-telemetry/weaver/pull/1978) by @lmolkova)
- 💥 BREAKING CHANGE 💥 v2: `deprecated` must be structured (`renamed`, `obsoleted`, `uncategorized`); `unspecified` is removed and v1 string deprecations convert to `uncategorized`. `note` is required except on `renamed`, and is omitted from diff output when absent. Resolved v2 registries from older versions must be regenerated. Live-check `deprecated` advice context now holds a structured `deprecated` object instead of `deprecation_reason`/`deprecation_note`. Fixes [#1828](https://github.com/open-telemetry/weaver/issues/1828), [#988](https://github.com/open-telemetry/weaver/issues/988) - ([#1929](https://github.com/open-telemetry/weaver/pull/1929) by @lmolkova)
- Document the Rego `input` and `data` of each policy stage and add a JSON schema for live-check advice policy input (`weaver registry json-schema -j live-check-advice-input-v2`). Fixes [#694](https://github.com/open-telemetry/weaver/issues/694) - ([#1975](https://github.com/open-telemetry/weaver/pull/1975) by @lmolkova)
- Report unresolved attribute refs in unused internal attribute groups under native V2 resolution, as the V1 path does. Fixes [#1930](https://github.com/open-telemetry/weaver/issues/1930) - ([#1954](https://github.com/open-telemetry/weaver/pull/1954) by @Eliot5566)

# [0.29.0] - 2026-12-03

- Bound MiniJinja template execution with a `10,000,000` fuel limit and a `256`-frame recursion limit in `weaver_forge`. ([#1959](https://github.com/open-telemetry/weaver/pull/1959) by @jsuereth)
- 💥 BREAKING CHANGE 💥 v2: fail resolution when `deprecated.renamed_to` on an attribute, signal, or refinement does not name a definition of the same signal or attribute in the registry or its dependencies (`RenamedToTargetNotFound`, `RenamedToItself`). Fixes [#673](https://github.com/open-telemetry/weaver/issues/673) - ([#1951](https://github.com/open-telemetry/weaver/pull/1951) by @lmolkova)
- Enforce hermetic `jaq` filter evaluation in `weaver_forge` by removing the `env`, `halt`, and `halt_error` standard library builtins. ([#1952](https://github.com/open-telemetry/weaver/pull/1952) by @jsuereth)
- Enforce unified configurable size (`--vdir-max-size` / `[vdir].max_size`, default `512MiB`) and archive entry-count (`--vdir-max-archive-files` / `[vdir].max_archive_files`, default `50000`) limits for virtual directory HTTP downloads and `.zip` / `.tar.gz` archive extraction, accepting `"unlimited"`, `"none"`, or `0` to disable bounds. ([#1948](https://github.com/open-telemetry/weaver/pull/1948) by @jsuereth)
  - 💥 BREAKING CHANGE 💥 (`weaver_common`, `weaver_semconv`, `weaver_resolver` library APIs) Remove direct `VirtualDirectory::*` constructors (`try_new`, `try_from_opt`, `try_new_with_auth`, `try_from_opt_with_auth`) in favor of `VirtualDirectoryLoader` (`open`, `open_opt`, `with_auth`, `with_limits`), replace `RegistryRepo::{try_new_with_auth, try_new_dependency_with_auth}` with `RegistryRepo::{try_new_with_loader, try_new_dependency_with_loader}`, and replace `WeaverResolverConfig::{auth, vdir_limits}` with `WeaverResolverConfig::vdir_loader` (plus `with_vdir_limits` and `with_vdir_loader`).
- `weaver serve` runs `/api/v1/registry/filter` filters on the blocking thread pool, so slow filters no longer stop the server from answering other requests. ([#1957](https://github.com/open-telemetry/weaver/pull/1957) by @kamphaus)
- Optimize `registry update-markdown --v2` by caching the registry. Fixes [#1938](https://github.com/open-telemetry/weaver/issues/1938) - ([#1940](https://github.com/open-telemetry/weaver/pull/1940) by @lmolkova)
- Add span links (`links`) to V2 span definitions, allowing spans to declare links to target spans with optional descriptions and link attributes. ([#1731](https://github.com/open-telemetry/weaver/pull/1731) by @vesari)
- 💥 BREAKING CHANGE 💥 v2: `stability` is required on enum members, in both the parser and the JSON schemas. v1 members without `stability` convert to `development`. Fixes [#1146](https://github.com/open-telemetry/weaver/issues/1146) - ([#1928](https://github.com/open-telemetry/weaver/pull/1928) by @lmolkova)
- Resolve pure `definition/2` registries directly into V2 schemas under `--v2` without lowering through V1. ([#1918](https://github.com/open-telemetry/weaver/pull/1918) by @jsuereth)
  - 💥 BREAKING CHANGE 💥 Reject duplicate inline `- ref:` entries for the same attribute within a single V2 signal, attribute group, entity, or refinement (`DuplicateAttributeRef`).
  - 💥 BREAKING CHANGE 💥 Reject duplicate local definitions, duplicate refinement IDs, rival imported definitions, and local-vs-imported or refinement-vs-imported ID collisions as fatal errors in native V2 (`DuplicateAttributeId`, `DuplicateGroupId`, `DuplicateMetricName`, `DuplicateGroupName`).
  - 💥 BREAKING CHANGE 💥 Enforce checked dependency upgrades when dependency version conflict resolution selects a newer compatible dependency version, failing with `AttributeNotFoundInUpgradedSchema`, `GroupNotFoundInUpgradedSchema`, or `EntityNotFoundInUpgradedSchema` if a referenced item was removed or excluded.
  - 💥 BREAKING CHANGE 💥 (`weaver_resolver` library API) Mark `WeaverResolverConfig` `#[non_exhaustive]` with builder setters, remove the pre-converted V1 `imports` field from `LoadedSemconvRegistry::Unresolved`, and add `ResolutionTarget`, `SourceFormat`, `ResolvedSchemaCache`, and `WeaverResolvedSchema::into_v2`.
  - 💥 BREAKING CHANGE 💥 Represent edges in the materialized (Forge) `dependency_graph` as `{ schema_url, upgraded_from? }` objects (`DependencyEdge`) instead of bare URL strings so graph edges always point at the chosen version in `dependencies` while recording `upgraded_from` when dependency version conflict resolution upgraded a declared dependency; `ForgeResolvedRegistry`, Jinja `lookup_entity`, and Rego `semconv.defining_registry` resolve lookups by both chosen and `upgraded_from` URLs.
  - Hide `dependency_resolution.exclude: true` items across dependency boundaries in V2 so dependents report standard unresolved or unmatched diagnostics instead of `ExcludedFromDependencyResolution`.
  - Emit `MixedRegistryUsesV1Path` / `V1DependencyUsesV1Path` when mixed or V1 inputs use the V1 resolution path under `--v2`.
  - Fix `ref_group` in native V2 to resolve non-excluded public attribute groups from dependencies (including packaged V2 dependencies) across base signals, groups, and refinements (fixes [#1843](https://github.com/open-telemetry/weaver/issues/1843)).
  - Fix V2 refinements inheriting `entity_associations` (with explicit `entity_associations: []` clearing inherited associations) and event `name` from the refined signal, sort resolved V2 refinements by `id`, linearize resolved `dependencies` for Forge rendering, and fix recursive `YamlValue::Ord` comparison for nested maps and arrays.
- 💥 BREAKING CHANGE 💥 Drop the regorus `yaml` feature to remove the last transitive `serde_yaml` dependency. The `yaml.marshal`, `yaml.unmarshal` and `yaml.is_valid` Rego built-ins are no longer available. Fixes [#1830](https://github.com/open-telemetry/weaver/issues/1830) - ([#1927](https://github.com/open-telemetry/weaver/pull/1927) by @lmolkova)
- Fix `--registry .` and `--registry ..` loading no definition files. Fixes [#1838](https://github.com/open-telemetry/weaver/issues/1838) - ([#1877](https://github.com/open-telemetry/weaver/pull/1877) by @konippi)
- `live-check` and `infer` accept OTLP/HTTP (`http/protobuf`) on `--otlp-http-port`, which defaults to `4318` and is bound alongside the gRPC port. Fixes [#1563](https://github.com/open-telemetry/weaver/issues/1563) - ([#1912](https://github.com/open-telemetry/weaver/pull/1912) by @jerbly)
- Add a `load_registry` tool to `registry mcp` that swaps the served registry without restarting the server. It takes the same values as `--registry`. A new `get_registry_info` tool describes the served registry. ([#1890](https://github.com/open-telemetry/weaver/pull/1890) by @jerbly)
- `registry live-check --fail-on` now works with `--no-stats`: the highest finding level is still tracked, so the exit code follows the threshold and the warning is gone. Since `--fail-on` defaults to `violation`, `--no-stats` runs now exit 1 when violations are found - pass `--fail-on=none` to keep the old behavior. Fixes [#1577](https://github.com/open-telemetry/weaver/issues/1577) - ([#1907](https://github.com/open-telemetry/weaver/pull/1907) by @jerbly)
- Live-check: `registry_coverage` now counts the spans of a v2 registry, reported as `seen_registry_spans`. A span is seen when a matcher names it as the `signal`. ([#1913](https://github.com/open-telemetry/weaver/pull/1913) by @jerbly)
- Live-check: add a `[live-check.coverage]` config section with `include` and `exclude` patterns that set which registry names `registry_coverage` counts, and `--fail-on-coverage-below` (`fail_below`) to exit non-zero when coverage is below a fraction. v2 registries only. Fixes [#1474](https://github.com/open-telemetry/weaver/issues/1474) - ([#1913](https://github.com/open-telemetry/weaver/pull/1913) by @jerbly)
- Fix live-check attaching the resource of an earlier OTLP export to spans, metrics and logs that arrive without one. ([#1910](https://github.com/open-telemetry/weaver/pull/1910) by @jerbly)
- Live-check rego advice policies can read an attribute by key: each `attributes` list in the policy input has an `attributes_by_key` map next to it. Fixes [#1680](https://github.com/open-telemetry/weaver/issues/1680) - ([#1910](https://github.com/open-telemetry/weaver/pull/1910) by @jerbly)
- 💥 BREAKING CHANGE 💥 `advice_policies` in the `[live-check]` and `[mcp]` sections of `.weaver.toml` is now a list. `--advice-policies` can be passed more than once, and `builtin://otel.rego` keeps the built-in policies alongside custom ones. The built-in `make_advice` helpers move to the `live_check_advice.builtin` package, so a custom policy can define its own. Fixes [#1679](https://github.com/open-telemetry/weaver/issues/1679) - ([#1911](https://github.com/open-telemetry/weaver/pull/1911) by @jerbly)
- Add `regex_captures` Jinja filter in `weaver_forge` to extract the first regex match and its positional capture groups as a list. Fixes [#109](https://github.com/open-telemetry/weaver/issues/109) - ([#1659](https://github.com/open-telemetry/weaver/pull/1659) by @konippi)
- Live-check over OTLP keeps map and bytes attribute values, and log bodies are no longer in Rust debug format. Fixes [#1872](https://github.com/open-telemetry/weaver/issues/1872) - ([#1873](https://github.com/open-telemetry/weaver/pull/1873) by @lmolkova)
- 💥 BREAKING CHANGE 💥 Migrate YAML parsing from the unmaintained `serde_yaml` crate to `serde-saphyr` (`2.0`) for strict YAML 1.2 specification compliance. ([#1832](https://github.com/open-telemetry/weaver/pull/1832) by @jsuereth)
  - **Multiline quoted scalar indentation**: Continuation lines in multiline single- or double-quoted flow scalars (`'...'` / `"..."`) inside a block mapping must be indented strictly more than the enclosing block (YAML 1.2.2 `[69] s-flow-line-prefix(n)`), rather than at the same column as the mapping key.
  - **Block scalar trailing newlines at EOF & strict YAML 1.2 booleans**: Clipped block scalars (`>` and `|`) at the end of a file without a trailing newline now consistently preserve the trailing `\n`, and YAML 1.1 boolean literals (such as `yes`/`no`/`on`/`off`) are no longer coerced to booleans.
  - Drop support for `open-telemetry/semantic-conventions` `v1.26.0` and `v1.27.0` (which contained non-compliant multiline quoted scalar indentation in `exception.yaml`, fixed in `v1.28.0`). The minimum supported semantic-conventions version is now `v1.28.0`.
- Fix explicitly empty notes on V2 signal refinements inheriting the parent note. Omitted notes still inherit. Fixes [#1840](https://github.com/open-telemetry/weaver/issues/1840) - ([#1841](https://github.com/open-telemetry/weaver/pull/1841) by @lmolkova)
- 💥 BREAKING CHANGE 💥 v2: entities and entity refinements must have at least one identity attribute. When resolving for v2, v1 entities without identifying attributes become public attribute groups with a warning, so they can't be refined or used in entity associations. Refinements can no longer promote descriptive attributes to identity. Fixes [#1752](https://github.com/open-telemetry/weaver/issues/1752) - ([#1759](https://github.com/open-telemetry/weaver/pull/1759), [#1885](https://github.com/open-telemetry/weaver/pull/1885) by @lmolkova)
- Fix ZIP cloaking vulnerability (CVE-2026-115905) by upgrading `zip` to `9.1.3` and enabling header consistency validation during archive extraction. ([#1867](https://github.com/open-telemetry/weaver/pull/1867) by @lquerel)

# [0.28.0] - 2026-10-14

- Fix the JSON Schema of `SchemaUrl` to describe a string, matching how it is serialized. ([#1825](https://github.com/open-telemetry/weaver/pull/1825) by @lmolkova)
- Add `[[policy.finding_filters]]` to `.weaver.toml` to suppress policy findings. ([#1820](https://github.com/open-telemetry/weaver/pull/1820) by @lmolkova)
- Live-check no longer reports false `invalid_format` and `extends_namespace` advice for v2 attributes and templates referenced from a dependency. The advice now finds attributes the same way as the other checks: in the matched signal and attribute groups, or also in the whole registry and its dependencies with `--search-all-attributes`. Fixes [#1814](https://github.com/open-telemetry/weaver/issues/1814) - ([#1819](https://github.com/open-telemetry/weaver/pull/1819) by @jerbly)
- Add vdir documentation and safety features. We no longer untar symlinks or allow
  non-local files to be extracted. ([#1817](https://github.com/open-telemetry/weaver/pull/1817) by @jsuereth)
- Remove `requirement_level` from Entity identity; a warning is emitted if `requirement_level` is set. Fixes [#986](https://github.com/open-telemetry/weaver/issues/986) - ([#1813](https://github.com/open-telemetry/weaver/pull/1813) by @jsuereth)
- Fix `registry live-check --emit-otlp-logs` sending findings back to its own OTLP listener, which with the default ports made every finding a new sample to check. Live-check now stops at startup with an error when the logs endpoint is its own listener, and logs the endpoint it uses. ([#1782](https://github.com/open-telemetry/weaver/pull/1782) by @jerbly)
- Fix `OTEL_EXPORTER_OTLP_ENDPOINT` being ignored by `registry emit` and `registry live-check --emit-otlp-logs`. When no endpoint is set with `--endpoint` / `--otlp-logs-endpoint` or in `.weaver.toml`, the signal's `OTEL_EXPORTER_OTLP_<SIGNAL>_ENDPOINT`, then `OTEL_EXPORTER_OTLP_ENDPOINT`, now apply before the `http://localhost:4317` default. ([#1782](https://github.com/open-telemetry/weaver/pull/1782) by @jerbly)
- Add `unref` to v2 signal refinements to unreference inherited attributes. ([#1799](https://github.com/open-telemetry/weaver/pull/1799) by @lmolkova)
- Support user-provided JQ modules via `jq_modules` in `weaver.yaml` to share custom functions in templates. Fixes [#565](https://github.com/open-telemetry/weaver/issues/565) - ([#1768](https://github.com/open-telemetry/weaver/pull/1768) by @LJimmy007)

# [0.27.0] - 2026-10-02

- Support virtual-directory format for `--advice-policies` and `--advice-data` in live-check. ([#1760](https://github.com/open-telemetry/weaver/pull/1760) by @lmolkova)
- 💥 BREAKING CHANGE 💥 `registry live-check --output http`: `POST /stop` no longer returns the report. It stops the run and returns once the report is ready. Read the report with the new `GET /report`, then end the process with the new `POST /shutdown`. Reading the report is no longer tied to the process exiting, so large reports are never truncated. In this mode `--inactivity-timeout` is ignored: the client owns the run. Fixes [#1657](https://github.com/open-telemetry/weaver/issues/1657). ([#1770](https://github.com/open-telemetry/weaver/pull/1770) by @jerbly)
- Live-check reports now retain OTLP context on their samples, including span and log trace IDs, timestamps, span-event and link context, and metric data-point timing. OTLP finding logs are correlated with their source spans. ([#1749](https://github.com/open-telemetry/weaver/pull/1749) by @clarsen)
- Live-check matchers ([#1721](https://github.com/open-telemetry/weaver/pull/1721) by @jerbly)
  - Added `[[live-check.matchers]]`. A matcher uses a CEL expression to select samples, and names the v2 signal and attribute groups they are checked against. v2 registries only.
  - A matcher's `attribute_groups` lists the attribute groups allowed on a sample. Their definitions are used for the attribute checks, but an attribute missing from the sample is not reported. To enforce a group's requirement levels, name it in the new `strict_attribute_groups`. A signal's own attributes are always enforced.
  - A `span_event` matcher cannot name a `signal`. A semantic convention event is a log-based event, and a span event has a different data model, so the two are not comparable. A span event's attributes are checked with `attribute_groups` or `strict_attribute_groups`, or with a Rego policy, and span events do not count toward event coverage. ([#1793](https://github.com/open-telemetry/weaver/pull/1793) by @jerbly)
  - New findings: `kind_mismatch` and `unexpected_attribute`. A v2 metric or log raises `unexpected_attribute` against the signal its name resolves to, or against the matcher's signal when a matcher sets `signal`.
  - By default, a v2 registry compares an attribute with the signal and attribute groups of its match. With `search_all_attributes`, it also searches the whole registry and its dependencies. v1 is unchanged.
  - Every sample's result holds a `match_info` with the signal, the attribute groups, and what each applied matcher contributed.
  - Statistics count the samples each matcher matched and errored on. A matcher that matched nothing is reported as a warning.
  - Added `-D`/`--param` and `--params` to pass parameters to the output template. The ansi format reads `show_finding_id`, which labels a finding with its id instead of its level.
  - Added [Matchers](crates/weaver_live_check/docs/matchers.md), a guide with a worked example for each sample type. Corrected the config section in the live-check and config READMEs from `[live_check]` to `[live-check]`. The underscore form was silently ignored.
- 💥 BREAKING CHANGE 💥 Fix live-check treating any key that starts with a template's name as an instance of it: `http.request.headers.host` no longer matches the template `http.request.header`, and now raises `missing_attribute`. A dot must follow the template name. The namespace separator is a fixed `.` throughout, so `registry mcp --namespace-separator` and its `[mcp] namespace_separator` config key are removed. Fixes [#1743](https://github.com/open-telemetry/weaver/issues/1743) - ([#1775](https://github.com/open-telemetry/weaver/pull/1775) by @jerbly)
- Config sections are checked when they are read. A command section in `.weaver.toml` that does not deserialize, or an unknown key under `[live-check]`, now stops the run instead of being ignored. ([#1721](https://github.com/open-telemetry/weaver/pull/1721) by @jerbly)
- 💥 BREAKING CHANGE 💥 Fixes [#1741](https://github.com/open-telemetry/weaver/issues/1741) `registry infer` renames `--grpc-address` and `--grpc-port` to `--otlp-grpc-address` and `--otlp-grpc-port` to match `registry live-check`. Its listener settings move from `[infer]` to `[infer.otlp]` (`grpc_address`, `grpc_port`, `admin_port`, `inactivity_timeout`), the same shape as `[live-check.otlp]`, and an unknown key under `[infer]` now stops the run. ([#1780](https://github.com/open-telemetry/weaver/pull/1780) by @jerbly)
- Fix findings on resource samples being emitted without the resource's attributes. ([#1612](https://github.com/open-telemetry/weaver/pull/1612) by @fabiovincenzi)
- Fix: a `ref` to an attribute of a published (packaged) dependency resolving as `required` when it sets no `requirement_level`. It now takes the default, `recommended`, as it already did when the dependency is resolved from source. A new signal, an attribute group, or a refinement adding an attribute its parent does not carry were all affected. ([#1789](https://github.com/open-telemetry/weaver/pull/1789) by @jerbly)
- Fix signals imported from a published (packaged) dependency adding their attributes to the importing registry's `registry.attributes`, as if it defined them. A dependent registry could then `ref` those attributes through it, reaching past the dependencies it declares. An imported span, metric, event, entity or attribute group now records each attribute as a reference to the registry that defines it, as it already did when the dependency is resolved from source. ([#1790](https://github.com/open-telemetry/weaver/pull/1790) by @jerbly)
- Fix an attribute group imported from a published (packaged) dependency being left out of the resolved v2 registry. A published registry holds only public groups, so an imported group is now public and kept, with its requirement levels, as it already was when the dependency is resolved from source. ([#1791](https://github.com/open-telemetry/weaver/pull/1791) by @jerbly)

# [0.26.1] - 2026-09-02

- Fix `weaver-installer.sh` failing to detect Unix platforms due to missing bash shell in release workflow. ([#1744](https://github.com/open-telemetry/weaver/issues/1744))

# [0.26.0] - 2026-09-02

- 💥 BREAKING CHANGE 💥 `registry live-check` and `registry infer` now bind their OTLP and HTTP admin listeners to `127.0.0.1` instead of `0.0.0.0`, so they no longer listen on every local address by default. Pass `--otlp-grpc-address` (live-check) or `--grpc-address` (infer) to bind a specific interface, or `0.0.0.0` for all of them. The admin listener now binds to the same address as the OTLP listener rather than always to `0.0.0.0`. ([#1740](https://github.com/open-telemetry/weaver/pull/1740) by @lmolkova)
- Add selectable Rustls crypto providers (`crypto-ring`, `crypto-aws-lc`, `crypto-openssl`, `crypto-openssl-vendored`, `crypto-symcrypt`), with `crypto-ring` as the default. ([#1712](https://github.com/open-telemetry/weaver/pull/1712) by @lquerel)
- Add resolve configuration to allow overriding schema URLs for dependencies in `weaver.yaml` and `.weaver.toml`. ([#1693](https://github.com/open-telemetry/weaver/pull/1693) by @jsuereth)
- Add `entity_refs` and `lookup_entity` to the `semconv` Rego library, so an `after_resolution` policy can read the entity definition that an `entity_associations` leaf names, including one a dependency defines. `entity_refs` walks the `one_of` and `all_of` levels of an association. ([#1719](https://github.com/open-telemetry/weaver/pull/1719) by @jerbly)
- Add a `lookup_entity` Jinja function, which turns an `entity_associations` leaf into the entity definition it names, for `weaver registry generate` on a v2 registry. ([#1718](https://github.com/open-telemetry/weaver/pull/1718) by @jerbly)
- Live-check now follows a v2 `entity_associations` reference into a dependency, or to an entity refinement, neither of which the checker could see before: those entities went unchecked, so a resource missing their required attributes passed clean. A Rego advice policy can read the same v2 definitions, as `data.entities`. ([#1716](https://github.com/open-telemetry/weaver/pull/1716) by @jerbly)
- 💥 BREAKING CHANGE 💥 An `entity_associations` leaf in the materialized schema now says which registry defines the entity, as the published schema already did. A leaf that was the bare name `host` is now `{ type: host, provenance: { source: <schema url> } }`, and a leaf with no provenance means this registry defines it. A template, jq filter or Rego policy that read the leaf as a string reads `.type` instead, and the `serve` UI and its API are updated too. ([#1710](https://github.com/open-telemetry/weaver/pull/1710) by @jerbly)
- `dependencies` in the materialized (forge) schema is now a map keyed by schema url holding each registry once, and the `dependency_graph` gives the direct dependencies of each. ([#1730](https://github.com/open-telemetry/weaver/pull/1730) by @jerbly)
- Fix a legacy `type: resource` group converting to a v2 entity whose type kept the group-id prefix. The entity type now comes from the group's `name`, as it always did for imports, and falls back to the id when the group has none. Every `resource` group of semconv v1.33.0 has this shape, so `resource.host` became the entity `resource.host` rather than `host`, and an `entity_associations` entry naming `host` matched nothing. ([#1704](https://github.com/open-telemetry/weaver/pull/1704) by @jerbly)
- 💥 BREAKING CHANGE 💥 (v2 only) The resolution no longer strips a leading `entity.` or `span.` prefix from the type. I.e. an entity authored as `type: entity.test` now keeps the type `entity.test` instead of `test`. ([#1704](https://github.com/open-telemetry/weaver/pull/1704) by @jerbly)
- Report two groups whose ids differ but that take one id in the v2 output, as a warning. A v2 signal id drops the group-type prefix, so the groups `entity.host` and `host` both become the entity `host` and the second silently replaced the first. ([#1704](https://github.com/open-telemetry/weaver/pull/1704) by @jerbly)
- 💥 BREAKING CHANGE 💥 Resolve every `entity_associations` entry, and record which registry defines the entity it names. A name that nothing in scope defines now fails resolution, as does one that two dependencies each declare an unrelated entity under. A private entity (`dependency_resolution.exclude`) satisfies an association only for a signal that is private too. In the v2 resolved schema an association leaf is now an object (`{ type, provenance }`) instead of a bare entity type; `provenance.source` indexes `dependencies` and is absent for an entity of this registry. ([#1704](https://github.com/open-telemetry/weaver/pull/1704) by @jerbly)
- Disallow `stability` and `deprecated` on v2 attribute references. ([#1720](https://github.com/open-telemetry/weaver/pull/1720) by @lmolkova)
- Report an `imports` pattern that matched nothing in any dependency, as a warning. A typo or a stale name was previously dropped in silence. ([#1701](https://github.com/open-telemetry/weaver/pull/1701) by @jerbly)
- Fix a span imported from a v2 dependency losing the `sampling_relevant` setting on its attributes. This is per-span state, held on the span's attribute reference rather than on the catalog attribute, so the import path never read it. Refining such a span was unaffected. ([#1694](https://github.com/open-telemetry/weaver/pull/1694) by @jerbly)
- Fix `imports` never matching a legacy `type: resource` entity in a dependency. Such a group sets no `name` and holds its entity type in the group id, so the matcher now matches the group id as well as the name. ([#1694](https://github.com/open-telemetry/weaver/pull/1694) by @jerbly)
- Fix a definition reached by two paths through the dependency graph being imported twice, which produced duplicate groups and misleading duplicate-declaration warnings. Imported groups are now deduplicated as the per-dependency results are joined. ([#1694](https://github.com/open-telemetry/weaver/pull/1694) by @jerbly)
- Restore support for dependencies declared by `name` + `registry_path` in legacy (v1) manifests. ([#1696](https://github.com/open-telemetry/weaver/pull/1696) by @lmolkova)
- Fix the v2 conversion dropping an attribute that has no `stability` from the signal that declares it. The catalog lookup required the field to be present, so an entity could be published with an empty `identity`. A missing stability now converts to `development`, the documented default, instead of `alpha`. ([#1695](https://github.com/open-telemetry/weaver/pull/1695) by @jerbly)
- Fix elements inherited from a transitive dependency being reported as locally defined. A resolved schema's `dependencies` set is the table that `DependencyRef` provenance indexes into, but it listed only direct dependencies, so anything reaching the registry through a dependency-of-a-dependency had no entry to point at. It now records the full closure. ([#1655](https://github.com/open-telemetry/weaver/pull/1655) by @jerbly)
- Fix provenance and resolution of attributes inherited from dependencies. ([#1669](https://github.com/open-telemetry/weaver/pull/1669) by @lmolkova)
- Drop signal refinements from the forge v1 schema representation. ([#1676](https://github.com/open-telemetry/weaver/pull/1676) by @lmolkova)
- Refactor semantic convention v1 and v2 models and schemas into dedicated modules. ([#1732](https://github.com/open-telemetry/weaver/pull/1732) by @jsuereth)
- Live-check: preserve instrumentation scope through OTLP ingestion, expose it to Rego policies, and render it in standard output. ([#1605](https://github.com/open-telemetry/weaver/pull/1605) by @McGluut)
- Live-check: add support for OTel Profiles ([#1698](https://github.com/open-telemetry/weaver/pull/1698) by @flehner)

# [0.25.1] - 2026-07-28

- Fix v2 attribute resolution so a `ref` inside an included group (`ref_group`) merges field-by-field instead of replacing the whole attribute. ([#1634](https://github.com/open-telemetry/weaver/pull/1634) by @lmolkova)
- Make schema_url mandatory for manifest dependencies ([#1651](https://github.com/open-telemetry/weaver/pull/1651) by @jerbly)
- Fix imported groups keeping the losing version's definition and provenance ([#1650](https://github.com/open-telemetry/weaver/pull/1650) by @jerbly)
- Fix imported attributes losing their origin registry provenance ([#1649](https://github.com/open-telemetry/weaver/pull/1649) by @jerbly)
- Fix live-check admin server (and /stop) shutting down 60s after startup ([#1645](https://github.com/open-telemetry/weaver/pull/1645) by @NimrodAvni78)
- Fix signals imported from a dependency losing their per-signal attribute data. When several signals reference the same attribute with different `requirement_level` or `role`, each imported signal was re-pointed at whichever variant of the attribute was registered first. E.g. silently rewriting requirement levels or dropping `role: identifying` from imported entities. Each signal now references the attribute variant it actually declares. Per-name conflict resolution still applies to root-attribute provenance. ([#1635](https://github.com/open-telemetry/weaver/pull/1635) by @jerbly)

# [0.25.0] - 2026-07-24

- Use semantic conventions v2 for `weaver registry infer`. ([#1334](https://github.com/open-telemetry/weaver/pull/1334) by @ArthurSens)
- Expand dependency conflict resolution to allow different versions of a dependency when their major versions are compatible. Llatest version in the major series wins. ([#1573](https://github.com/open-telemetry/weaver/pull/1573) by @jsuereth)
- Add `--fail-on <violation|improvement|information|none>` to `weaver registry live-check` to choose the severity threshold that produces a non-zero exit code. ([#1517](https://github.com/open-telemetry/weaver/pull/1517) by @cijothomas)
- Fix ([#733](https://github.com/open-telemetry/weaver/issues/733)) - default an enum member's `value` to its `id` when no explicit `value` is provided. ([#1444](https://github.com/open-telemetry/weaver/pull/1444) by @nanookclaw)
- Regenerate the `weaver-config.json` JSON schema so it matches the current configuration. ([#1606](https://github.com/open-telemetry/weaver/pull/1606) by @jerbly)
- Live-check: (Fixes: [#1626](https://github.com/open-telemetry/weaver/issues/1626)) fix a shutdown race where `live-check --output http` could exit before the `/stop` response was fully delivered, resetting the connection on large reports. The live-check command now waits for the admin HTTP server's graceful shutdown to finish before exiting. ([#1632](https://github.com/open-telemetry/weaver/pull/1632) by @jerbly)
- Live-check: (Fixes: [#1614](https://github.com/open-telemetry/weaver/issues/1614)) add `[[live-check.finding_level_overrides]]` to rewrite a finding's level instead of dropping it (e.g. treat `undefined_enum_variant` as a violation), scoped by the same `signal_type`/`sample_names` rules as `finding_filters`. ([#1625](https://github.com/open-telemetry/weaver/pull/1625) by @jerbly)
- Change v2 refinement attribute precedence so `ref_group` details win over inherited attributes. ([#1604](https://github.com/open-telemetry/weaver/pull/1604) by @lmolkova)
- Make `deprecated.note` optional for `{reason: renamed}` - inferred from `renamed_to`. ([#1622](https://github.com/open-telemetry/weaver/pull/1622) by @lmolkova)
- Add v2 entity refinements to the resolved and materialized schema, allow to refine attributes without changing entity identity. ([#1588](https://github.com/open-telemetry/weaver/pull/1588) by @lmolkova)
- Live-check: (Fixes: [#1613](https://github.com/open-telemetry/weaver/issues/1613)) add `sample_names` to `[[live-check.finding_filters]]` to scope a filter to matching sample names, with glob wildcard support (also added to `exclude_samples`). ([#1619](https://github.com/open-telemetry/weaver/pull/1619) by @jerbly)
- Add a tree view to the `serve` UI's search page, grouping results by namespace with expand/collapse controls, and a "Hide deprecated" toggle (on by default) for both the list and tree views. ([#1595](https://github.com/open-telemetry/weaver/pull/1595) by @jerbly)
- Support signal refinements over a published dependency. ([#1587](https://github.com/open-telemetry/weaver/pull/1587) by @lmolkova)
- 💥 BREAKING CHANGE 💥 Preserve per-attribute `requirement_level` on attribute refs of public attribute groups in the v2 resolved and materialized schemas. Each entry in an attribute group's `attributes` is now an object (`{ base, requirement_level }`) instead of a bare `attribute_catalog` index. ([#1584](https://github.com/open-telemetry/weaver/pull/1584) by @lmolkova)
- Use the OS-native certificate store (via ureq's `platform-verifier` feature) to validate TLS connections for remote registry downloads, instead of a fixed bundled root CA list. ([#1583](https://github.com/open-telemetry/weaver/pull/1583) by @jerbly)
- Fix panic when a registry, policy, or template path uses a commit SHA. ([#1414](https://github.com/open-telemetry/weaver/pull/1414))
- Add a stats dashboard with charts to the `serve` UI. ([#1570](https://github.com/open-telemetry/weaver/pull/1570) by @jerbly)
- Add `semconv_grouped_entities` JQ helper. ([#1560](https://github.com/open-telemetry/weaver/pull/1560) by @lmolkova)
- Add optional `when` clause to template entries in `weaver.yaml` — a JQ expression that gates whether a template is applied. ([#1561](https://github.com/open-telemetry/weaver/pull/1561) by @lmolkova)
- Add `[template]` section to `.weaver.toml` with `acronyms` and `text_maps`, applied on top of every template's `weaver.yaml`. ([#1561](https://github.com/open-telemetry/weaver/pull/1561) by @lmolkova)
- Add optional `name` field to `SpanRefinement` in v2 syntax, and fix span name propagation so refinements (and imported spans) inherit the base span's `name` when they don't override it. ([#1403](https://github.com/open-telemetry/weaver/pull/1403) by @lmolkova)
- Fix `registry update-markdown` so it does not require `registry` subdirectory matching `registry generate` behavior. ([#1544](https://github.com/open-telemetry/weaver/pull/1544) by @lmolkova)
- Live-check: support loading additional Rego data from glob patterns via `--advice-data`. ([#1539](https://github.com/open-telemetry/weaver/pull/1539) by @lmolkova).
- Refactor resolution engine so we can support multiple schema urls registered
  and cached ([#1504](https://github.com/open-telemetry/weaver/pull/1504) by @jsuereth).
- Change `--include-unreferenced` so that this is the same as creating a
  a set of `import:` statements in the registry manifest. ([#1442](https://github.com/open-telemetry/weaver/pull/1442) by @jsuereth)

# [0.24.2] - 2026-06-23

- Fix boolean flags (`--v2`, `--skip-policies`, etc.) consuming the following positional argument; bare flags work again and `--flag=false` overrides `.weaver.toml`. ([#1532](https://github.com/open-telemetry/weaver/pull/1532) by @jerbly)
- Add `--fail-on <violation|improvement|information|none>` to `weaver registry live-check` to choose the severity threshold that produces a non-zero exit code. Defaults to `violation` (preserves the current behavior). ([#1473](https://github.com/open-telemetry/weaver/issues/1473))

# [0.24.1] - 2026-06-21

- Fix stack overflow when generating OpenAPI spec ([#1521](https://github.com/open-telemetry/weaver/pull/1521) by @jerbly)

# [0.24.0] - 2026-06-19

- Add `requirement_level` (`recommended`/`opt_in`) for all v2 signals (metrics, spans, events, entities). ([#1515](https://github.com/open-telemetry/weaver/pull/1515) by @lmolkova)
- Add `dependency_resolution.exclude` annotation to hide attributes, groups, and signals from registries that depend on this one. ([#1458](https://github.com/open-telemetry/weaver/pull/1458) by @lmolkova)
- Add `one_of` and `all_of` combinators to `entity_associations`, letting a signal (span, metric, or event) require any-of or all-of a set of entities, nested arbitrarily. A bare list of entity references remains supported and is treated as an implicit `one_of`. See [`semconv-syntax.v2.md`](schemas/semconv-syntax.v2.md#entity-associations). ([#1493](https://github.com/open-telemetry/weaver/pull/1493) by @jerbly)
- Add `weaver-live-check-start` and `weaver-live-check-stop` composite GitHub Actions for CI integration. ([#1448](https://github.com/open-telemetry/weaver/pull/1448))
- Rename `resolved_schema_uri` to `resolved_registry_uri` in publication manifest and in `package` command. ([#1425](https://github.com/open-telemetry/weaver/pull/1425))
- Fix V2 resolver overwriting `SpanName.note` with the span type id during resolution. ([#1401](https://github.com/open-telemetry/weaver/pull/1401))
- Add `semconv_grouped_events` JQ helper with v1/v2 options parity and coverage. ([#1439](https://github.com/open-telemetry/weaver/pull/1439))
- New feature ([#1344](https://github.com/open-telemetry/weaver/issues/1344)) - Support authenticated HTTP downloads of remote registries, including GitHub private release assets. Auth is configured per-URL via `[[auth]]` entries in `.weaver.toml` (longest `url_prefix` wins), with tokens sourced from a literal `token`, a `token_env` variable, or a `token_command` helper (e.g. `["gh", "auth", "token"]`). ([#1356](https://github.com/open-telemetry/weaver/pull/1356) by @jerbly)
- New feature - `.weaver.toml` project configuration now covers all subcommands allowing for simplified configuration management. See the [README.md](https://github.com/open-telemetry/weaver/blob/main/crates/weaver_config/README.md) ([#1410](https://github.com/open-telemetry/weaver/pull/1410) by @jerbly)
- Fix ([#1297](https://github.com/open-telemetry/weaver/issues/1297)) - Live-check: entity validation now supported. ([#1426](https://github.com/open-telemetry/weaver/pull/1426) by @jerbly)
- Live-check OTLP log findings are now dog-fooded: the event schema, attributes, and enumerations are defined in a semconv model and code-generated using Weaver's own templates. See [`finding.md`](crates/weaver_live_check/docs/finding.md) for the generated reference documentation and [`dog-fooding.md`](crates/weaver_live_check/docs/dog-fooding.md) for the full dog-fooding guide.

  💥 BREAKING CHANGES 💥 to the log schema:
  - `attribute_name` → `attribute_key` (in `weaver.finding.context`)
  - `weaver.finding.sample_type` → `weaver.finding.sample.type`
  - `weaver.finding.signal_type` → `weaver.finding.signal.type`
  - `weaver.finding.signal_name` → `weaver.finding.signal.name`
  - `weaver.finding.resource_attribute.<key>` → `weaver.finding.resource.attribute.<key>`

  ([#1232](https://github.com/open-telemetry/weaver/pull/1232) by @jerbly)

# [0.23.0] - 2026-04-22

- New feature ([#1247](https://github.com/open-telemetry/weaver/issues/1247), [#1248](https://github.com/open-telemetry/weaver/issues/1248)) - `.weaver.toml` project configuration file for `live-check`. Covers all `live-check` CLI flags plus `[[live_check.finding_filters]]` for dropping findings by ID, minimum level, sample name, and signal type. CLI flags take precedence over config values. Use `--config` or auto-discovery from CWD. ([#1256](https://github.com/open-telemetry/weaver/pull/1256) by @jerbly)
- Fix attribute catalog sorting for attributes with the same key when converting from v1 to v2 catalog. ([#1359](https://github.com/open-telemetry/weaver/pull/1359) by @michaelvanstraten)
- Fix ([#1323](https://github.com/open-telemetry/weaver/issues/1323)) - Live-check: treat observed `int` as compatible with expected `double` attribute type, avoiding false violations from OTLP serializers (e.g. JS) that emit `int_value` for integral numbers. ([#1331](https://github.com/open-telemetry/weaver/pull/1331) by @jerbly)
- Fix CLI so it doesn't error out early when loading a resolved schema. ([#1304](https://github.com/open-telemetry/weaver/pull/1304) by @jsuereth)
- 💥 BREAKING CHANGE 💥 Use `schema_url` to track registries consistently in lineage / provenance ([#1298](https://github.com/open-telemetry/weaver/pull/1298) by @jsuereth)
- Publish and document missing JSON schemas. Add `head_schema_url`/`baseline_schema_url` to diff v2. ([#1106](https://github.com/open-telemetry/weaver/pull/1106) by @lmolkova)
- Add `--allow-git-credentials` global flag to enable system credential helpers (e.g. `osxkeychain`, `git-credential-manager`) when cloning private registries. By default, git operations remain isolated for security. ([#1306](https://github.com/open-telemetry/weaver/pull/1306) by @jerbly)
- MCP: Add `browse_namespace` tool and `findings_only` output mode for `live_check`. Add configurable namespace separator via `--namespace-separator`. ([#1324](https://github.com/open-telemetry/weaver/pull/1324) by @jerbly)
- chore(deps): update all patch versions. ([#1379](https://github.com/open-telemetry/weaver/pull/1379) by @renovate[bot])
- Remove vendored openssl dependency. ([#1380](https://github.com/open-telemetry/weaver/pull/1380) by @sapatrjv)

# [0.22.1] - 2026-03-13

- Fix: Update release workflow for pnpm migration (use pnpm lockfile instead of npm lockfile). ([#1289](https://github.com/open-telemetry/weaver/pull/1289) by @jerbly)

# [0.22.0] - 2026-03-14

- Add support for git references in the registry url ([#182](https://github.com/open-telemetry/weaver/issues/182) by @sebasnabas)
- New feature ([#1153](https://github.com/open-telemetry/weaver/issues/1153)) - Live-check now has a `/health` endpoint that can be used in long-running scenarios to confirm readiness and liveness of the live-check server. ([#1193](https://github.com/open-telemetry/weaver/pull/1193) by @jerbly)
- New feature ([#1100](https://github.com/open-telemetry/weaver/issues/1100)) - Set `--output=http` to have live-check send its report as the response to `/stop`. ([#1193](https://github.com/open-telemetry/weaver/pull/1193) by @jerbly)
- Unified output handling across all registry subcommands. Builtin output formats (json, yaml, jsonl) are now available in `registry stats`, `registry diff`, and `registry resolve`. `registry stats` also supports `--templates` for custom text output templates. ([#1200](https://github.com/open-telemetry/weaver/pull/1200) by @jerbly)
- New feature ([#1152](https://github.com/open-telemetry/weaver/issues/1152)) - Live-check with `--emit-otlp-logs` will now include the attributes from the resource in the emitted log record, this helps to identify the source of the finding in a multi-source environment. ([#1206](https://github.com/open-telemetry/weaver/pull/1206) by @jerbly)
- New Experimental feature: `weaver registry infer` command that listens for OTLP telemetry and infers a semantic convention registry file from the received data. Supports spans, metrics, events, and resource attributes. Includes configurable gRPC address/port, admin server for graceful shutdown, and inactivity timeout. ([#1138](https://github.com/open-telemetry/weaver/pull/1138) by @ArthurSens)
- Fix: Include unit in inferred schema even if empty to prevent live-check failures. ([#1284](https://github.com/open-telemetry/weaver/pull/1284) by @ArthurSens)
- Use `schema_url` in registry manifest, dependencies, and resolved schema instead of `registry_url`. Parse registry name and version
  from it. ([#1202](https://github.com/open-telemetry/weaver/pull/1202) by @lmolkova)
- Default to `manifest.yaml` for registry manifest file, deprecate `registry_manifest.yaml` and add warning when it's used. ([#1202](https://github.com/open-telemetry/weaver/pull/1202) by @lmolkova)
- 💥 BREAKING CHANGE 💥 (Fixes [#760](https://github.com/open-telemetry/weaver/issues/760)) - Auto-escaping is now off by default (`none`) for all templates, regardless of file extension. To opt in, set `auto_escape: html` or `auto_escape: json` per template in `weaver.yaml`. Within a template, `{% autoescape false %}` blocks can selectively disable escaping for sections. Use `|tojson` for explicit JSON/YAML value escaping where needed. ([#1239](https://github.com/open-telemetry/weaver/pull/1239) by @jerbly)
- 💥 BREAKING CHANGE 💥 Replace `version: "2"` with `file_format: definition/2` for v2 definition schema ([#1154](https://github.com/open-telemetry/weaver/pull/1154) by @lmolkova)
- Add JSON schema for resolved registry v2 ([#1261](https://github.com/open-telemetry/weaver/pull/1261) by @lmolkova)
- Add `weaver registry package` command to generate manifest and write resolved schema. ([#1254](https://github.com/open-telemetry/weaver/pull/1254) by @lmolkova)
- Fix: `weaver registry package` command not producing output due to warnings. ([#1271](https://github.com/open-telemetry/weaver/pull/1271) by @lmolkova)
- Update JSON Schema v2 to include `file_format` ([#1262](https://github.com/open-telemetry/weaver/pull/1262) by @lmolkova)
- Add JSON schema for `PolicyFinding`, make `context` field optional. ([#1270](https://github.com/open-telemetry/weaver/pull/1270) by @lmolkova)
- Deprecate `weaver registry resolve` command, please use `weaver registry generate` or `package` instead ([#1255](https://github.com/open-telemetry/weaver/pull/1255) by @lmolkova)
- Support `imports` for all signal types and public attribute groups in v2 registry. ([#1267](https://github.com/open-telemetry/weaver/pull/1267) by @jsuereth)
- Support refinements in v2 syntax: metric names, notes, etc. are now copied from the refined group. ([#1250](https://github.com/open-telemetry/weaver/pull/1250) by @jsuereth)
- Fix stability/ordering issues in v2 publishing; attributes are now sorted and deduplicated consistently. ([#1282](https://github.com/open-telemetry/weaver/pull/1282) by @jsuereth)
- Fix resolution for dependencies: both v1 and v2 resolution now returns the correct attribute from the right registry when using dependencies. ([#1280](https://github.com/open-telemetry/weaver/pull/1280) by @lmolkova)
- JQ helper v2 for spans: fixes and improvements. ([#1251](https://github.com/open-telemetry/weaver/pull/1251) by @lmolkova)
- Fix 404 on template-type attributes in the `weaver serve` API. ([#1240](https://github.com/open-telemetry/weaver/pull/1240) by @jerbly)
- New Experimental feature: `weaver serve` UI migrated to React. ([#1147](https://github.com/open-telemetry/weaver/pull/1147) by @nicolastakashi)
- New feature: out-of-the-box markdown documentation templates for generating signal documentation (metrics, spans, events, attributes, resources) from a semantic conventions registry. ([#1166](https://github.com/open-telemetry/weaver/pull/1166) by @vesari)

# [0.21.2] - 2026-02-03

- New Experimental feature: `weaver serve` command to serve a REST API and web UI. ([#1076](https://github.com/open-telemetry/weaver/pull/1076) by @jerbly)
- Add support for diff schemas in `registry json-schema`([#1105](https://github.com/open-telemetry/weaver/pull/1105) by @lmolkova)
- 💥 BREAKING CHANGE 💥 Upgraded JSON schema generation to [2020-12 version of JSON Schema.](https://json-schema.org/draft/2020-12/schema) ([#1125](https://github.com/open-telemetry/weaver/pull/1125) by @jerbly)
- New Experimental feature: `weaver registry mcp` MCP server for a registry with search, get and live_check tools. ([#1113](https://github.com/open-telemetry/weaver/pull/1113) by @jerbly)
- Fix ([#1133](https://github.com/open-telemetry/weaver/issues/1133)) - Live-check: correctly handle `--no-stats` in report mode. ([#1142](https://github.com/open-telemetry/weaver/pull/1142) by @jerbly)
- Feature ([#1132](https://github.com/open-telemetry/weaver/issues/1132)) - Live-check: builtin output rendering for json, jsonl and yaml. ([#1157](https://github.com/open-telemetry/weaver/pull/1157) by @jerbly)

# [0.20.0] - 2025-12-11

- Add support for V2 schema in `weaver diff` ([#1053](https://github.com/open-telemetry/weaver/pull/1053) by @jsuereth)
- Add support for V2 schema in JQ helpers ([#1058](https://github.com/open-telemetry/weaver/pull/1058) by @lmolkova)
- Add support for V2 schema in weaver_forge ([#980](https://github.com/open-telemetry/weaver/pull/980) by @jsuereth)
- Add support for V2 schema in `weaver check` ([#1016](https://github.com/open-telemetry/weaver/pull/1016) by @jsuereth)
- Add support for V2 schema in `emit` ([#1019](https://github.com/open-telemetry/weaver/pull/1019) by @jerbly)
- Add support for V2 schema in `live-check` ([#1022](https://github.com/open-telemetry/weaver/pull/1022) by @jerbly)
- 💥 BREAKING CHANGE 💥 `Violation` and `Advice` have been renamed
  to `PolicyFinding`. We now use the same structure between all
  rego policies in weaver. ([#1038](https://github.com/open-telemetry/weaver/pull/1038) by @jsuereth)
- Add Log support for emit and live-check ([#1042](https://github.com/open-telemetry/weaver/pull/1042) by @jerbly)
- Add OTLP log emission for policy findings in live-check. Whenever a PolicyFinding is created, a log_record is emitted to your configured OTLP endpoint. ([#1045](https://github.com/open-telemetry/weaver/pull/1045) by @jerbly)
- Deprecate `weaver registry search` command. This command is not compatible with V2 schema and will be removed in a future version. Users should search the generated documentation instead. ([#1057](https://github.com/open-telemetry/weaver/pull/1057) by @jerbly)
- Add support for continuous live-check sessions with `--inactivity-timeout=0`, `--output=none` and `--no-stats` ([#1066](https://github.com/open-telemetry/weaver/pull/1066) by @jerbly)

# [0.19.0] - 2025-11-04

- Add support for attribute_group (public and internal) in schema v2 ([#933](https://github.com/open-telemetry/weaver/pull/933) by @lmolkova)
- Live-check report changes ([#943](https://github.com/open-telemetry/weaver/pull/943) by @lmolkova)
  - 💥 BREAKING CHANGE 💥 `value` property in `Advice` is renamed to `advice_context`
  - Advice now contains `signal_type` and `signal_name` properties to simplify post-processing
  - Message format is changed to include all dynamic details about the advice
- The target and the `registry` sub-directory are now optional for the
  `weaver registry generate` command. ([#962](https://github.com/open-telemetry/weaver/pull/962) by @lquerel)
- Deterministic sorting of output ([#982](https://github.com/open-telemetry/weaver/pull/982) by @kuklyy)
- Fix panic in `update-markdown` ([#990](https://github.com/open-telemetry/weaver/pull/990) by @jsuereth)
- Cleanup log output ([#995](https://github.com/open-telemetry/weaver/pull/995) by @lmolkova)

# [0.18.0] - 2025-09-17

- Fail when JQ filters fail ([#894](https://github.com/open-telemetry/weaver/pull/894) by @lmolkova)
- Update cargo-dist ([#905](https://github.com/open-telemetry/weaver/pull/905) by @jerbly)
- Update OTLP support to 1.7 ([#907](https://github.com/open-telemetry/weaver/pull/907) by @jerbly)
- Add debug logs for template config loading ([#934](https://github.com/open-telemetry/weaver/pull/934) by @lmolkova)
- Always serialize brief and registry_url ([#929](https://github.com/open-telemetry/weaver/pull/929) by @jsuereth)
- Fail when template doesn't match a file ([#928](https://github.com/open-telemetry/weaver/pull/928) by @lmolkova)

# [0.17.1] - 2025-08-15

- Fix error messages to ignore new version variants ([#880](https://github.com/open-telemetry/weaver/pull/880) by @jsuereth)

# [0.17.0] - 2025-08-08

- Filter based on deprecation, stability, and annotations in signal JQ helpers
  ([#870](https://github.com/open-telemetry/weaver/pull/870) by @lmolkova)
- Documentation and Repo cleanup ([#873](https://github.com/open-telemetry/weaver/pull/873) by @lquerel))
- Support structured deprecation info on enum members.
  ([#823](https://github.com/open-telemetry/weaver/pull/823) by @lmolkova)
- Don't serialize default values and empty arrays when resolving semantic conventions.
  ([#822](https://github.com/open-telemetry/weaver/pull/822) by @lmolkova)
- Add support for registry dependency chain, a->b->c. This pattern is useful when making narrow application registries that depend on a corporate registry based on the OpenTelemetry semantic conventions. Max depth is 10.
  ([#856](https://github.com/open-telemetry/weaver/pull/856) by @jerbly)
- Improve doc usage section ([#851](https://github.com/open-telemetry/weaver/pull/851) by @tombrk)

# [0.16.1] - 2025-07-04

- Fix github release actions.

# [0.16.0] - 2025-07-03

- Reverts the `value_type` feature.
  ([#816](https://github.com/open-telemetry/weaver/pull/816) by @jerbly)
- Adds annotations to enum members ([#812](https://github.com/open-telemetry/weaver/pull/812) by @lmolkova)

# [0.15.3] - 2025-06-24

- Add `imports` section to semconv spec. Custom registries can now import groups
  by name or by wildcard. ([#769](https://github.com/open-telemetry/weaver/pull/769/) by @lquerel)
- Add support for metrics to `registry emit`
  ([#767](https://github.com/open-telemetry/weaver/pull/767) by @jerbly)
- Adds `value_type` to metric: `int` or `double`. Data-point and exemplar values are live-checked.
  ([#773](https://github.com/open-telemetry/weaver/pull/773) by @jerbly)

# [0.15.2] - 2025-05-30

- Improve the quality of error messages emitted by Weaver
  ([#759](https://github.com/open-telemetry/weaver/pull/759) by @lquerel)
- Remove deprecated `allow_custom_values` from the codebase and YAML files
  ([#758](https://github.com/open-telemetry/weaver/pull/758) by @trisch-me)
  As a result of this change, `allow_custom_values` will be ignored in registry
  version 1.26.0, which was the last version to support it.

# [0.15.1] - 2025-05-27

- Add support for metrics in Live Check. ([#728](https://github.com/open-telemetry/weaver/pull/728) by @jerbly)
- Fix #750 - Dual registry resolves incorrectly. ([#753](https://github.com/open-telemetry/weaver/pull/753) by @lquerel)
- Fail on unstructured `deprecated` note (behind `--future` flag) ([#737](https://github.com/open-telemetry/weaver/pull/737) by @lmolkova)

# [0.15.0] - 2025-05-01

- Add support for attributes of type `any`. ([#707](https://github.com/open-telemetry/weaver/pull/707) by @lquerel)
- Add shell completion functionality. ([#682](https://github.com/open-telemetry/weaver/pull/682) by @larrys)
- Add support for remote templates and policies. ([#700](https://github.com/open-telemetry/weaver/pull/700) by @lquerel)
- Add [Live Check](https://github.com/open-telemetry/weaver/blob/main/crates/weaver_live_check/README.md) for Spans via OTLP/JSON and loose Attributes via JSON/Text. ([#630](https://github.com/open-telemetry/weaver/pull/630) by @jerbly)
- 💥 BREAKING CHANGE 💥 `resource` groups are now called `entity` groups. All JQ helper methods have been updated, but any template directly interacting with
  `group.type` may be broken. Use `entity` instead of `resource` group type in your Jinja templates. ([#714](https://github.com/open-telemetry/weaver/pull/714) by @jsuereth)
- 💥 BREAKING CHANGE 💥 - All logging and diagnostics now go to `stderr`. Override diagnostics with `--diagnostic-stdout`. ([#721](https://github.com/open-telemetry/weaver/pull/721) by @jerbly)
- Support for simplified Template Type Examples format where the key/attribute name is no longer included. ([#710](https://github.com/open-telemetry/weaver/pull/710) by @jerbly)

## [0.14.0] - 2025-04-10

What's changed

- Add support for 2 semconv registries. ([#627](https://github.com/open-telemetry/weaver/pull/627) by @lquerel).
- Add support for annotations on attributes and groups. ([#645](https://github.com/open-telemetry/weaver/pull/645) by @lquerel).
- 💥 BREAKING CHANGE 💥 - Upgrade to version 0.4.0 of regorus [requires all v0 policies to be modified](https://github.com/microsoft/regorus/pull/373). Policy upgrade instructions [here](https://www.openpolicyagent.org/docs/latest/v0-upgrade/#upgrading-rego) may help. ([#651](https://github.com/open-telemetry/weaver/pull/651) by @jerbly).
- Stability level `Deprecated` is deprecated. Conventions should be deprecated via `deprecated` field and should keep the original stability. ([#607](https://github.com/open-telemetry/weaver/pull/607) by @lmolkova).
- 💥 BREAKING CHANGE 💥 The `constraints` feature is no longer supported in semantic conventions yaml schema.
  The earliest version of semantic convention weaver is able to read has moved to 1.26.0. ([#611](https://github.com/open-telemetry/weaver/pull/611) by @lmolkova).
- Make `type` property required on the semantic convention group (behind `--future` flag). ([#611](https://github.com/open-telemetry/weaver/pull/611) by @lmolkova).
- Exclude attributes declared with `code_generation.exclude` annotations in `semconv_attributes` and other JQ attribute helpers. ([#662](https://github.com/open-telemetry/weaver/pull/662) by @lmolkova)
- Sort metrics by name in all JQ helpers. ([#573](https://github.com/open-telemetry/weaver/issues/573) by @lmolkova)

## [0.13.2] - 2025-02-13

What's changed

- Add a `note` field to all deprecated variants and generate a formatted value when
  not provided in the semconv files. ([#602](https://github.com/open-telemetry/weaver/pull/602) by @lquerel).

## [0.13.1] - 2025-02-12

What's changed

- For issue [#596](https://github.com/open-telemetry/weaver/issues/596) - Fix the Jinja deprecated test to accept the
  new deprecated format. ([#597](https://github.com/open-telemetry/weaver/pull/597) by @lquerel).

## [0.13.0] - 2025-02-07

What's changed

- **Breaking Change**: Introduced a new `weaver registry diff` command to generate a diff report between two versions of
  the semantic convention registry. This PR introduces a breaking change in the semantic conventions schema. While the
  text-based `deprecated` field is still supported for compatibility reasons, future semantic conventions should use the
  new `deprecated` structured format. ([#400](https://github.com/open-telemetry/weaver/pull/400/) by @lquerel).
  - The `deprecated` field is now a structured field defining the precise reason for deprecation. The semantic
    conventions must be updated to adopt this new format.
  - The changes related to the `deprecated` field (i.e., string → struct) also have a potential impact on certain
    templates that reference the `deprecated` field as containing text. These templates will need to be updated to use
    the `brief` field, which provides a textual explanation of the reasons for the deprecation.

- Improvement of comment generation: removal of `<p>` tags that precede `@` Javadoc tags.
  ([#574](https://github.com/open-telemetry/weaver/pull/574) by @trask).
- For Issue [#564](https://github.com/open-telemetry/weaver/issues/564) - Require attributes and event fields to have stability: Added warnings for missing stability
  on: Attributes, Enum members in attributes, Event AnyValues, Enum members in AnyValues. ([#568](https://github.com/open-telemetry/weaver/pull/568) by @jerbly).
- For issue [#569](Add include_stability config into semconv_grouped_attributes): `is_experimental` returns `true` by default. ([#570](https://github.com/open-telemetry/weaver/pull/570) by @jerbly).
- Added an OTLP receiver to Weaver to prepare for the `weaver registry live-check` command. (see [#548](https://github.com/open-telemetry/weaver/pull/548) by @lquerel)
- Add is_array filter and test for AttributeType. ([#540](https://github.com/open-telemetry/weaver/pull/540) by @arthurDiff).
- Refactored CLI registry commands to remove some duplication. Resolving the registry with policy checks is common for
  `generate`, `resolve` and `check`. ([#536](https://github.com/open-telemetry/weaver/pull/536) by @jerbly).
  - Added missing `after_resolution` policy checks to `generate` and `resolve` through the common code.
  - Removed the deprecated `--registry-git-sub-dir` option.
  - Fixed bug in `check` if `--skip-policies` was specified then it would not fail for any validation errors.
- Semantic Conventions Issue [#1513](https://github.com/open-telemetry/semantic-conventions/issues/1513) - Make span_kind required in yaml and break down multi-kind span
  definitions - ([#542](https://github.com/open-telemetry/weaver/pull/542) by @jerbly).
  - Updated the EBNF and JSON schema to define `span_kind` as mandatory for `span` group types. Added a group validity
    check as a warning.
- First iteration of the new command: `registry emit`. Emits a semantic convention registry as example spans to your
  OTLP receiver. This may be useful in testing/simulation scenarios. ([#549](https://github.com/open-telemetry/weaver/pull/549) by @jerbly)
- For issue [#569](Add include*stability config into semconv_grouped_attributes): added `stable_only` boolean flag as a parameter for
  `semconv_signal`, `semconv_grouped_attributes`, and other `semconv*\*`JQ semconv helpers. When`stable_only`is set to`true`,
corresponding helper function returns stable conventions only. If the flag is not set or set to false, stability filtering does not apply.
It's recommended to use `stable_only`flag instead of`exclude_stability` parameter.
  ([#588](https://github.com/open-telemetry/weaver/pull/588) by @lmolkova)

## [0.12.0] - 2024-12-09

What's changed

- Issue [#502](https://github.com/open-telemetry/weaver/issues/502) - Support stability definitions from [OTEP 232](https://github.com/open-telemetry/oteps/blob/main/text/0232-maturity-of-otel.md) - ([#504](https://github.com/open-telemetry/weaver/pull/504) by @jerbly).
  - Stability enum now has these variants: `stable`, `development`, `deprecated`, `alpha`, `beta`, `release_candidate`
  - `unmaintained` is not supported yet.
  - `experimental` is still accepted when parsing but aliased to `development`.
  - The minijinja test, `experimental`, now returns true for any variant other than `stable`.
  - EBNF and JSON schema updated to define the new enum without the `experimental` variant.
- Issue [#301](https://github.com/open-telemetry/weaver/issues/301) - Warn against usage of `allow_custom_values`. ([#514](https://github.com/open-telemetry/weaver/pull/514) by @jerbly).
- Fixed rego typos, attrigute and deprecaded ([#517](https://github.com/open-telemetry/weaver/pull/517) by @jerbly).
- Create better HTML comment parser - Allow more semconv snippet headers ([#512](https://github.com/open-telemetry/weaver/pull/512) by @jsuereth).
- Add javadoc <p> tag after lists ([#511](https://github.com/open-telemetry/weaver/pull/511) @trask).
- Javadoc <p> tags should only precede paragraphs ([#510](https://github.com/open-telemetry/weaver/pull/510) by @trask).
- More consistent newline behavior ([#509](https://github.com/open-telemetry/weaver/pull/509) by @trask).
- Add test cases to cover a paragraph after a list ([#508](https://github.com/open-telemetry/weaver/pull/508) by @trask).

Important note: Our CI/CD pipeline has been updated to use Rust cross-compilation, significantly speeding up the ARM
target (see [#506](https://github.com/open-telemetry/weaver/pull/506, thanks to @bernot-dev). If you encounter any
issues on ARM, please let us know as soon as possible. Thank you!

## [0.11.0] - 2024-12-05

What's changed

- Detect duplicate group ids, group names, and metric names. ([#382](https://github.com/open-telemetry/weaver/pull/382) by lquerel).
- Add support for Maps `map[]` to the definition of an `AnyValue`. ([#396](https://github.com/open-telemetry/weaver/pull/396) by @MSNev).
- Update semconv schema, syntax doc and validity check to correctly define `stability` as optional for attribute groups. ([#467](https://github.com/open-telemetry/weaver/pull/467) by @jerbly).
- Fix issue [#405](https://github.com/open-telemetry/weaver/issues/405) - Updated the EBNF and JSON schema to define the `extends` or `attributes` requirement mandatory for all group types except `metric` and `event`. Added a group validity check as a warning. ([#494](https://github.com/open-telemetry/weaver/pull/494) by @jerbly).
- Allow adding a description when using opt_in requirement level ([#392](https://github.com/open-telemetry/weaver/pull/392) by @joaopgrassi)
- Add warning that issues when using prefix on groups ([#407](https://github.com/open-telemetry/weaver/pull/407) by @jsuereth)
- Update comment filter to remove trailing spaces ([#453](https://github.com/open-telemetry/weaver/pull/453) by @jsuereth)
- Metrics and Events don't require attributes ([#494](https://github.com/open-telemetry/weaver/pull/494) by @jerbly)
- Added an option to follow symbolic links when loading the registry in various parts of the codebase. ([#468](https://github.com/open-telemetry/weaver/pull/468) by @leo6leo)
- Provide max line-length in comment filter. ([#454](https://github.com/open-telemetry/weaver/pull/454) by @jsuereth)

## [0.10.0] - 2024-09-23

What's changed

- Add support log based `event` definitions with a `body` of new `AnyValue` type. ([#297](https://github.com/open-telemetry/weaver/pull/297) by @MSNev).
- Add `escape_square_brackets` into `comment_formats` markdown configuration. ([#379](https://github.com/open-telemetry/weaver/pull/379) by @lquerel).
- Add `enforce_trailing_dots` into the `comment_formats` configuration. ([#378](https://github.com/open-telemetry/weaver/pull/378) by @lquerel).
- Add support for `indent_type` in both the comment filter and the `comment_formats` configuration. ([#377](https://github.com/open-telemetry/weaver/pull/377) by @lquerel).
- Add `regex_replace` filter to support replacing text using regex. ([#380](https://github.com/open-telemetry/weaver/pull/380) by @lquerel).
- Bump opentelemetry_sdk from 0.24.1 to 0.25.0 (#369)
- Bump opentelemetry-stdout from 0.5.0 to 0.25.0 (#368)
- Bump anyhow from 1.0.88 to 1.0.89 (#370)
- Bump regorus from 0.2.4 to 0.2.5 (#375)
- Bump minijinja-contrib from 2.2.0 to 2.3.1 (#376)
- Bump minijinja from 2.2.0 to 2.3.1 (#371)
- Bump globset from 0.4.14 to 0.4.15 (#366)

## [0.9.2] - 2024-09-09

What's Changed

- Build X86 + ARM64 image ([#346](https://github.com/open-telemetry/weaver/pull/346) by jsuereth). The parameter
  `--platform=linux/x86_64` is no longer needed to run this image on MacOS.
- Update docker guide for home directory ([#356](https://github.com/open-telemetry/weaver/pull/356) by jsuereth).
- Fix clippy issues. ([#357](https://github.com/open-telemetry/weaver/pull/357) by jsuereth).
- Bump alpine from 3.20.2 to 3.20.3 (#360)
- Bump anyhow from 1.0.86 to 1.0.87 (#359)
- Bump serde from 1.0.209 to 1.0.210 (#358)
- Bump serde_json from 1.0.127 to 1.0.128 (#354)
- Bump clap from 4.5.16 to 4.5.17 (#351)
- Bump regorus from 0.2.3 to 0.2.4 (#350)
- Bump indexmap from 2.4.0 to 2.5.0 (#349)
- Bump minijinja-contrib from 2.1.2 to 2.2.0 (#347)
- Bump ratatui from 0.28.0 to 0.28.1 (#341)
- Bump flate2 from 1.0.32 to 1.0.33 (#342)
- Bump minijinja from 2.1.2 to 2.2.0 (#343)
- Bump serde from 1.0.208 to 1.0.209 (#344)
- Bump serde_json from 1.0.125 to 1.0.127 (#340)

## [0.9.1] - 2024-08-22

Fixes

- Warnings detected in the baseline registry are now ignored and non-fatal errors will not
  interrupt any command before it completes
  ([#337](https://github.com/open-telemetry/weaver/pull/337) by lquerel).

## [0.9.0] - 2024-08-19

What's Changed

- ([#309](https://github.com/open-telemetry/weaver/pull/309) by lquerel) Configurable Comment Filter to Support Multiple Programming Language Comment Formats.
  More details in [Weaver Force Doc](https://github.com/open-telemetry/weaver/blob/main/crates/weaver_forge/README.md)
  and [Weaver Configuration Doc](https://github.com/open-telemetry/weaver/blob/main/docs/weaver-config.md).
- ([#300](https://github.com/open-telemetry/weaver/pull/300) by lquerel) Validation for the examples attribute field.
- ([#322](https://github.com/open-telemetry/weaver/pull/322), [#312](https://github.com/open-telemetry/weaver/pull/312),
  [#319](https://github.com/open-telemetry/weaver/pull/319), [#318](https://github.com/open-telemetry/weaver/pull/318),
  [#312](https://github.com/open-telemetry/weaver/pull/312), [#304](https://github.com/open-telemetry/weaver/pull/304)
  by jsuereth) Many improvements have been made to the creation of the Weaver Docker image,
  which is now scoring an A on the Scout Docker image score.
  - Add Weaver docker image to dependabot tracking,
  - Add build attestations,
  - Stop using root user the docker image,
  - Use official docker action to build docker image,
  - Update docker to use release build.
- ([#311](https://github.com/open-telemetry/weaver/pull/311) by MSNev) Fix `unknown.com` test reference issue.
- ([#307](https://github.com/open-telemetry/weaver/pull/307) by lmolkova) Move semconv schema definition from build tools.
- ([#305](https://github.com/open-telemetry/weaver/pull/305) by lquerel) Detect root attribute name duplicates during the resolution process.
- ([#294](https://github.com/open-telemetry/weaver/pull/294) by lquerel) Add template-level parameters and file_name per template config.
- (#327) Bump `regorus` from 0.2.2 to 0.2.3.
- (#326, #317, #302) Bump `clap` from 4.5.13 to 4.5.16.
- (#325, #313) Bump `serde` from 1.0.205 to 1.0.208.
- (#324) Bump `alpine` from 3.18.3 to 3.20.2.
- (#323) Bump `rust` from 1.76.0-alpine3.18 to 1.78.0-alpine3.18.
- (#320, #315, #287) Bump `serde_json` from 1.0.122 to 1.0.125.
- (#316) Bump `indexmap` from 2.3.0 to 2.4.0.
- (#314, #308) Bump `markdown` from 1.0.0-alpha.18 to 1.0.0-alpha.20.
- (#310) Bump `ratatui`, `textarea` and `crossterm` version in lock-step.
- (#303, #299, #293) Bump `tui-textarea` from 0.5.2 to 0.6.1.
- (#298) Bump `ratatui` from 0.27.0 to 0.28.0.
- (#292) Bump `flate2` from 1.0.30 to 1.0.31.
- (#290) Bump `regex` from 1.10.5 to 1.10.6.
- (#286) Bump `crossterm` from 0.27.0 to 0.28.1.

## [0.8.0] - 2024-08-01

What's Changed

- (#257 by lquerel) Infrastructure to support backward-compatibility testing and, more generally, policies applied to multi-version registries.

```
weaver registry check \
--registry https://github.com/open-telemetry/semantic-conventions.git[model] \
--baseline-registry https://github.com/open-telemetry/semantic-conventions/archive/refs/tags/v1.26.0.zip[model] \
--policy compatibility_check.rego
```

- (#284 by MadVikingGod) The `--policy` flag now accepts directories.
- (#270 by @lquerel) Follow build tools’ case conversion rules. Numbers are no longer considered word splitters.
- (#276 by @jsuereth) Remove legacy way of writing templates for semconv.
- (#274 by @lquerel) Enhance error reporting for invalid JQ expressions.
- (#275 by @lquerel) The custom JQ filter semconv_grouped_metrics now sorts metrics by their metric_name (issue #268).
- (#256) Bump gix from 0.63.0 to 0.64.0.
- (#271) Bump jaq-parse from 1.0.2 to 1.0.3.
- (#272) Bump jaq-core from 1.5.0 to 1.5.1
- (#273) Bump toml from 0.8.16 to 0.8.17
- (#283) Bump minijinja from 2.1.0 to 2.1.1

## [0.7.0] - 2024-07-22

What's Changed

- Add support for new custom semconv JQ filters by @lquerel.
- Update Weaver Forge documentation and include a step-by-step guide for codegen authors by @lquerel.

The following new filters have been added to the Weaver Forge:

- `semconv_group_attributes_by_root_namespace`: Groups the attributes by their root namespace.
- `semconv_attributes($options)`: Extracts and processes semantic convention attributes based on provided options. $options is an object that can contain:
  - `exclude_stability`: a list of stability levels to exclude.
  - `exclude_deprecated`: a boolean to exclude deprecated metrics.
  - `exclude_root_namespace`: a list of root namespaces to exclude.
- `semconv_attributes`: Convenience function to extract all attributes without any filtering options.
- `semconv_grouped_attributes($options)`: Groups the processed attributes by their root namespace based on provided options. $options is an object that can contain:
  - `exclude_stability`: a list of stability statuses to exclude.
  - `exclude_deprecated`: a boolean to exclude deprecated metrics.
  - `exclude_root_namespace`: a list of root namespaces to exclude.
- `semconv_grouped_attributes`: Convenience function to group all attributes by their root namespace without any filtering options.
- `semconv_group_metrics_by_root_namespace`: Groups the metrics by their root namespace.
- `semconv_metrics($options)`: Extracts and processes semantic convention metrics based on provided options. $options is an object that can contain:
  - `exclude_stability`: a list of stability statuses to exclude.
  - `exclude_deprecated`: a boolean to exclude deprecated metrics.
  - `exclude_root_namespace`: a list of root namespaces to exclude.
- `semconv_metrics`: Convenience function to extract all metrics without any filtering options.
- `semconv_grouped_metrics($options)`: Groups the processed metrics by their root namespace based on provided options. $options is an object that can contain:
  - `exclude_stability`: a list of stability statuses to exclude.
  - `exclude_deprecated`: a boolean to exclude deprecated metrics.
  - `exclude_root_namespace`: a list of root namespaces to exclude.
- `semconv_grouped_metrics`: Convenience function to group all metrics by their root namespace without any filtering options.

## [0.6.0] - 2024-07-16

What's Changed

- Support for Hierarchical Weaver Config: We have added support for hierarchical configuration in Weaver.
  This allows more flexible and powerful configuration management. For more details, please refer to the
  documentation on [configuration file loading order and overriding rules](https://github.com/open-telemetry/weaver/blob/main/docs/weaver-config.md#configuration-file-loading-order-and-overriding-rules). by @lquerel in https://github.com/open-telemetry/weaver/pull/231
- Support for MiniJinja py_compat Extensions: This release includes support for MiniJinja py_compat
  extensions, enhancing compatibility with Python syntax. For more information, see the [documentation](https://github.com/open-telemetry/weaver/blob/main/crates/weaver_forge/README.md#jinja-filters). by @lquerel
  in https://github.com/open-telemetry/weaver/pull/239

## New Contributors

- @haidong made a first contribution in https://github.com/open-telemetry/weaver/pull/237

## [0.5.0] - 2024-07-02

What's Changed

- Add optional variant to requirement_level. by @MadVikingGod in https://github.com/open-telemetry/weaver/pull/199
- Add semconv_const filter to support semantic convention namespacing rules. by @lquerel in https://github.com/open-telemetry/weaver/pull/200
- Add display_name field. by @joaopgrassi in https://github.com/open-telemetry/weaver/pull/202
- Bump regex from 1.10.4 to 1.10.5 by @dependabot in https://github.com/open-telemetry/weaver/pull/205
- Bump clap from 4.5.6 to 4.5.7 by @dependabot in https://github.com/open-telemetry/weaver/pull/206
- New entry in developer guide to describe the process of adding new fields in the semantic convention registry by @lquerel in https://github.com/open-telemetry/weaver/pull/209
- Add Embed option for single attributes by @trisch-me in https://github.com/open-telemetry/weaver/pull/212
- Bump include_dir from 0.7.3 to 0.7.4 by @dependabot in https://github.com/open-telemetry/weaver/pull/213
- Add support for post-resolution policies by @lquerel in https://github.com/open-telemetry/weaver/pull/214
- split_id filter is singular by @bryannaegele in https://github.com/open-telemetry/weaver/pull/217
- Add Jinja whitespace control by @joaopgrassi in https://github.com/open-telemetry/weaver/pull/224

## New Contributors

- @MadVikingGod made their first contribution in https://github.com/open-telemetry/weaver/pull/199
- @joaopgrassi made their first contribution in https://github.com/open-telemetry/weaver/pull/202
- @trisch-me made their first contribution in https://github.com/open-telemetry/weaver/pull/212
- @bryannaegele made their first contribution in https://github.com/open-telemetry/weaver/pull/217

**Full Changelog**: https://github.com/open-telemetry/weaver/compare/v0.4.0...v0.5.0

## [0.4.0] - 2024-06-04

What's Changed

- First cut at a developer's guide to help onboarding users. by @jsuereth in https://github.com/open-telemetry/weaver/pull/166
- Detect and Process Policy Files into SemConv Registry + Generic Diagnostic Reporting by @lquerel in https://github.com/open-telemetry/weaver/pull/153
- Bump gix from 0.62.0 to 0.63.0 by @dependabot in https://github.com/open-telemetry/weaver/pull/170
- Update opentelemetry rust API by @lquerel in https://github.com/open-telemetry/weaver/pull/169
- Bump serde from 1.0.202 to 1.0.203 by @dependabot in https://github.com/open-telemetry/weaver/pull/176
- Support for loading templates from the file system or from an embedded representation in the app's binary. by @lquerel in https://github.com/open-telemetry/weaver/pull/171
- Add support for List of Array examples. by @jerbly in https://github.com/open-telemetry/weaver/pull/177
- Add distribution (binaries + installers) publishing workflows. by @jsuereth in https://github.com/open-telemetry/weaver/pull/179
- Generate JSON Schema for both Resolved Telemetry Schema and Resolved Registry by @lquerel in https://github.com/open-telemetry/weaver/pull/187
- Update README.md, fix Weaver checker link by @xrmx in https://github.com/open-telemetry/weaver/pull/191
- Support command line parameters to add an additional layer of configurability in the documentation/code generator. by @lquerel in https://github.com/open-telemetry/weaver/pull/195

## New Contributors

- @jerbly made their first contribution in https://github.com/open-telemetry/weaver/pull/177
- @xrmx made their first contribution in https://github.com/open-telemetry/weaver/pull/191

**Full Changelog**: https://github.com/open-telemetry/weaver/compare/v0.3.0...v0.4.0

## [0.3.0] - 2024-05-16

What's Changed

- Additional filters and tests by @lquerel in https://github.com/open-telemetry/weaver/pull/163
  - `instantiated_type`: Filters a type to return the instantiated type.
  - `enum_type`: Filters a type to return the enum type or an error if the type is not an enum.
  - `capitalize_first`: Capitalizes the first letter of a string.
  - `map_text` introduces a second parameter to define the default value if the name of the text map or the input are not found in the `text_maps` section (optional parameter).
  - `enum`: Tests if an attribute has an enum type.
  - `simple_type`: Tests if a type is a simple type (i.e.: string | string[] | int | int[] | double | double[] | boolean | boolean[]).
  - `template_type`: Tests if a type is a template type (i.e.: template[]).
  - `enum_type`: Tests if a type is an enum type.

**Full Changelog**: https://github.com/open-telemetry/weaver/compare/v0.2.0...v0.3.0

## [0.2.0] - 2024-04-26

Updates for Semantic Convention markdown generation, and beginnings of a suite of utilities for code generation.

What's Changed:

- Working rust codegen example by @lquerel in https://github.com/open-telemetry/weaver/pull/136
- Markdown snippet generation now uses weaver_forge templating by @jsuereth in https://github.com/open-telemetry/weaver/pull/141
- New Jinja filters and predicates for OTel by @lquerel in https://github.com/open-telemetry/weaver/pull/143
- `attribute_sort` filter to weaver_forge by @jsuereth in https://github.com/open-telemetry/weaver/pull/144
- Expanding collection of filters by @lquerel in https://github.com/open-telemetry/weaver/pull/162
- (chore) Removal of Old Tera Templates by @lquerel in https://github.com/open-telemetry/weaver/pull/145
- (fix) Expand id parsing by @jsuereth in https://github.com/open-telemetry/weaver/pull/152
- (fix) Update weaver to understand deprecated enum values. by @jsuereth in https://github.com/open-telemetry/weaver/pull/139

**Full Changelog**: https://github.com/open-telemetry/weaver/compare/v0.1.0...v0.2.0

## [0.1.0] - 2024-04-24

Initial release of OpenTelemetry weaver for usage in semantic-conventions repository.

This is a PREVIEW release, and stability guarantees are loose prior to 1.0.

What's Changed:

- The Weaver project, initially hosted by F5, has been moved to open-telemetry/weaver. The project's objectives have
  been redefined into two main phases/focuses: 1) semconv support, 2) application telemetry support.
- A Jinja-compatible template engine and a snippet-based generator have been completed and tested to support the
  semantic-convention repository. The template engine can be used for both documentation and code generation.
- A new policy engine (based on rego) has been added to the project to externalize the declaration of policies and to
  enhance the management, evolution, and maintainability of semantic conventions and application telemetry schemas. It leverages a set of rules or policies to ensure the coherence and quality of these conventions and schemas over time.
- A lot of documentation has been added to the entire project to make it easier to consume and contribute.
- A code coverage process has been implemented with the initial goal of keeping the project above 70% coverage.
- A process for cleaning up APIs has been initiated in anticipation of publishing the crates on crates.io. The
  weaver_semconv crate is the first to undergo this process.

## [unreleased]

### 🚀 Features

- _(registry)_ Improve resolved schema and registry api usability.
- _(registry)_ Introduce the concept of named registries
- _(stats)_ Implement registry stats command
- _(resolve)_ Implement registry resolve command
- _(template)_ Add a more complex example generating markdown files per group prefix
- _(template)_ Reimplement template generation based on minijinja + jaq (jq-like filters)
- _(cli)_ Add quiet mode
- _(generator)_ Add support for all group types
- _(generator)_ Add jq-like filter support to make artifact generation more flexible
- _(generator)_ Complete the weaver registry generate command.
- _(cli)_ Add update-markdown sub-command and align sub-command args in the registry command.
- _(registry)_ Improve unit test to check the generated markdown
- _(registry)_ Add unit test to check the generated markdown
- _(registry)_ Generate markdown from jinja2 templates
- _(template)_ Generate markdown files describing a registry
- _(template)_ Add template syntax configuration
- _(template)_ Initialize template engine with a root directory to support include clause.
- _(template)_ Expose template.set_file_name method to dynamically define the file name of the output.
- _(template)_ Generate registry from templates
- _(resolve)_ Improve error reporting
- _(resolve)_ Fix typo
- _(resolve)_ Implement `include` constraint
- _(resolve)_ Check `any_of` constraints
- _(template)_ Integrate with minininja
- _(template)_ Start integration of the case converter
- _(template)_ Replace tera with minijinja to improve error handling
- _(registry)_ Refactor registry sub-commands.
- _(registry)_ Add `weaver check registry` command
- _(resolver)_ Simplify semantic convention registry resolution function

### 🐛 Bug Fixes

- _(resolution)_ Adjust other unit tests to take into account the fix
- _(resolution)_ Make resolution process easy to test in unit tests
- _(resolution)_ Fix resolution order
- _(resolution)_ Create minimal example reproducing the bug

### 📚 Documentation

- _(template)_ Add documentation to describe the template engine.
- Describe crates layout and add README.md files for every crates in the workspace.
- Clean up README.md

### 🧪 Testing

- _(integration)_ Create integration test to check parsing and resolution of the official semconv repo.

### ⚙️ Miscellaneous Tasks

- _(coverage)_ Improve test coverage
- _(coverage)_ Remove xtask and main command line from the code coverage
- _(coverage)_ Apply `tarpaulin` coverage to the entire workspace
- _(install)_ Add `cargo tarpaulin` in the list of tools to install
- _(build)_ Trigger ci.yml workflow for all push and pull request
- _(coverage)_ Add test code coverage with cargo tarpaulin
- _(clippy)_ Add more clippy lints
- _(clippy)_ Fix more clippy issues
- _(clippy)_ Fix explicit_into_iter_loop clippy issue
- _(git)_ Make the output dir invisible for git
- _(changelog)_ Add git cliff configuration
- _(code)_ Make error enums non-exhaustive
- _(code)_ Implement #54
- _(code)_ Fix str_to_string clippy lint issues
- _(code)_ Implement #54 + new clippy lint rule
- _(build)_ Fix doc lint issue
- _(build)_ Fix GH action
- _(build)_ Add xtask
- _(build)_ Replace script/check_workspace with cargo xtask validate
- _(build)_ Define lint rules globally from the cargo workspace
- _(build)_ Clippy lint rules to remove unwrap and enforce must_use when needed
- _(build)_ Fix clippy issues
- _(doc)_ Update README.md to describe check and generate sub-commands
- _(build)_ Fix clippy issue
- _(build)_ Fix merge issue.
- _(build)_ Update cargo lock
- _(compatibility)_ Align attribute type and examples definitions
- _(compatibility)_ Align requirement level definition
- _(compatibility)_ Align stability definition
- _(compatibility)_ Make resolved registry compatible with official registry syntax
- _(clippy)_ Fix clippy lint issues
- _(error)_ Improve compound error management
- _(ci)_ Fix toolchain version issue
- _(ci)_ Attempt to fix toolchain version issue
- _(build)_ Fix ci workflow
- _(build)_ Fix scripts path
- _(build)_ Remove allowed-external-types.toml files from the Typos control.
- _(build)_ Add control procedures for workspace and public API policies
- _(build)_ Run build and test only with ubuntu target for now.
- _(build)_ Remove macos target for the build (API rate limit reached, we need to figure out that later).
- Add cargo lock file.
- _(dep)_ Bump dependency versions
- Migrate f5/otel-weaver repo to open-telemetry/weaver repo
