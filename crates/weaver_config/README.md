# Weaver Config

Project-level configuration for Weaver via `.weaver.toml`.

## Discovery and loading

Weaver walks up from the current working directory to find the first `.weaver.toml` file (like `.rustfmt.toml`). The `--config` CLI option on `live-check` can override discovery.

Configuration is applied in three layers, each overriding the previous:

1. **Hardcoded defaults** — defined in each command's generated `XxxConfig` struct
2. **`.weaver.toml`** — command-specific sections (e.g. `[emit]`, `[generate]`)
3. **CLI flags** — always win when provided

## `.weaver.toml` structure

```toml
#:schema schemas/weaver-config.json

# Shared registry settings — applied to all subcommands that accept a registry.
[registry]
path = "path/to/registry"
v2 = true

# Shared policy settings.
[policy]
skip = true

# Shared diagnostic output settings.
[diagnostics]
format = "ansi"   # ansi | json | gh_workflow_command

# Shared resolution settings — override dependency schema URLs with local or custom locations.
[resolve.schema_url_overrides]
"https://opentelemetry.io/schemas/1.28.0" = "path/to/local/1.28.0"
"https://opentelemetry.io/schemas/1.29.0" = "https://github.com/my-fork/semconv.git[model]"

# Shared template settings — applied on top of every template package's `weaver.yaml`.
[template]
acronyms = ["API", "HTTP", "SDK", "iOS"] 
jq_modules = ["jq/common.jq", "jq/rust.jq"]

[template.text_maps.namespace_mapping]
CICD = "CI/CD"

# Per-command sections — each matches the CLI subcommand name.
[emit]
stdout = true
endpoint = "http://localhost:4317"

[generate]
templates = "path/to/templates"
target = "rust"
output = "output"

[stats]
format = "text"

[diff]
format = "ansi"

[check]
# (no fields — check has no command-specific config)

[mcp]
namespace_separator = "."

[infer]
output = "./inferred-registry/"
grpc_port = 4317

[package]
output = "output"

# All annotations are stripped by default; use allow = ["*"] to keep all except denied paths.
# CLI --allow-annotation flags strictly narrow a config allowlist; --deny-annotation flags union.
[package.annotations]
allow = ["value", "dependency_resolution.exclude"]
deny = ["*.policy_exceptions"]

[update-markdown]
markdown_dir = "docs"
target = "markdown"
dry_run = false

[serve]
bind = "127.0.0.1:8080"

# Live-check has a richer nested config.
[live-check]
format = "json"
input_source = "stdin"

[[live-check.finding_filters]]
exclude = ["missing_namespace"]
```

See `schemas/weaver-config.json` for the full JSON schema (with VS Code / taplo completion support via the `#:schema` annotation above).

Location fields such as `[registry].path`, `[policy].paths`, `[resolve.schema_url_overrides]`, `[generate].templates`, `[update-markdown].templates`, `[live-check].advice_policies`, `[live-check].advice_data`, `[mcp].advice_policies`, and `[mcp].advice_data` accept [Virtual Directory (`vdir`)](/docs/vdir.md) references (`source[@refspec][[sub_folder]]`).

`jq_modules` is appended to any modules declared by the template package's
`weaver.yaml`. Paths are relative to the `.weaver.toml` file. Modules are
loaded in list order; a later definition wins on a filter-name collision,
including with Weaver's built-in JQ prelude. An empty list adds no modules and
does not remove modules declared by the template package.

### Dependency Resolution Overrides (`[resolve]`)

The `[resolve]` section configures how dependencies and schema URLs are resolved. This is a configuration-only setting (no CLI flags) designed for:

- **Local Development**: Developing interdependent registries simultaneously without needing to publish or modify the `manifest.yaml` dependency paths.
- **Air-Gapped / Offline CI**: Redirecting remote schema URL fetches to local directories, archives, or internal mirrors.
- **Testing Forks and Branches**: Redirecting a canonical dependency schema URL to a local checkout or Git fork.

```toml
[resolve.schema_url_overrides]
# Map a canonical schema URL to a local directory
"https://opentelemetry.io/schemas/1.28.0" = "path/to/local/1.28.0"
# Map to a specific Git repository subfolder
"https://opentelemetry.io/schemas/1.29.0" = "https://github.com/my-fork/semconv.git[model]"
```

Aliases `[resolve.overrides]` and `[resolve.dependency_overrides]` are also supported. When Weaver loads and resolves dependencies during commands such as `check`, `generate`, `package`, or `live-check`, any dependency with a matching schema URL will be redirected to the configured [Virtual Directory (`vdir`)](/docs/vdir.md) override path.

## Architecture

### `WeaverConfig`

The top-level config type. Typed fields hold the cross-cutting sections (`registry`, `policy`, `diagnostics`, `resolve`, `template`, `auth`). Per-command sections are kept as a raw `toml::Table` through `#[serde(flatten)]`. `command_config<C>(section)` deserializes one when a command asks for it.

### `CliOverrides` trait

Each command's `*Args` struct implements `CliOverrides`, which declares:

- `type Config` — the command-specific config struct (e.g. `EmitConfig`)
- `SUBCOMMAND` — the CLI subcommand name (e.g. `"emit"`), used for test introspection
- `extract_config` — deserializes the section from `WeaverConfig`
- `apply_overrides` — writes `Some` CLI values onto the config
- `excluded_args` / `config_only_fields` — drive the consistency test
- `apply_registry_overrides` / `apply_policy_overrides` / `apply_diagnostic_overrides` — handle shared args

`load_config(args, cfg)` executes the three-layer merge and returns `CommandConfig<C>` containing the merged command config plus effective registry, policy, resolution, and diagnostic configs.

### `#[derive(WeaverCommand)]` macro

The `weaver_macros` proc-macro generates the `XxxConfig` struct and the full `CliOverrides` impl from field annotations on the `*Args` struct. This eliminates boilerplate and keeps the config definition co-located with the CLI definition.

## Adding a new command

### 1. Create `src/registry/{name}.rs`

Annotate the Args struct with `#[derive(WeaverCommand)]`:

```rust
use weaver_config::{WeaverCommand, WeaverConfig};
use weaver_macros::weaver_command;  // proc_macro_attribute — must import directly, cannot re-export

// IMPORTANT: #[weaver_command] must appear BEFORE #[derive(...)].
// It is a proc-macro attribute that injects `[default: val]` doc comments so
// clap shows them in --help. Because attributes run in source order, placing
// #[derive] first means Args sees the original struct before injection happens.
#[weaver_command(section = "my-command")]  // must match the CLI subcommand name (kebab-case)
#[derive(Debug, Args, WeaverCommand)]
pub struct RegistryMyCommandArgs {
    /// Parameters to specify the semantic convention registry.
    #[command(flatten)]
    #[shared(registry)]          // generates apply_registry_overrides
    registry: RegistryArgs,

    /// Policy parameters.
    #[command(flatten)]
    #[shared(policy)]            // omit and add `no_policy` to #[weaver_command] if unused
    policy: PolicyArgs,

    /// Diagnostic output parameters.
    #[command(flatten)]
    #[shared(diagnostic)]
    pub diagnostic: DiagnosticArgs,

    /// A string option with a default. Doc comment becomes the JSON Schema description.
    #[arg(long)]
    #[config(default = "text")]
    pub format: Option<String>,

    /// An optional path with no default.
    #[arg(short, long)]
    #[config]
    pub output: Option<PathBuf>,

    /// CLI-only flag — not persisted to config.
    #[arg(long)]
    pub dry_run: Option<bool>,

    /// Config-only field (no CLI flag) — useful for values only meaningful in .weaver.toml.
    #[config_only(default = "output")]
    pub output_dir: Option<String>,
}
```

The macro generates:

```rust
// XxxConfig struct (name derived from section: "my-command" → MyCommandConfig)
#[derive(Debug, Clone, Deserialize, JsonSchema, PartialEq)]
#[serde(default)]
pub struct MyCommandConfig {
    pub format: String,           // unwrapped from Option because default is set
    pub output: Option<PathBuf>,  // kept as Option because no default
}

impl Default for MyCommandConfig { ... }
impl CliOverrides for RegistryMyCommandArgs { ... }
```

### Field annotations

| Annotation | Effect on generated `XxxConfig` | Notes |
|---|---|---|
| `#[config(default = "value")]` | `field: T` with the given default | Unwraps `Option<T>` to `T` |
| `#[config]` | `field: Option<T>`, default `None` | Keeps `Option<T>` |
| `#[config_only(default = "value")]` | Same as `#[config(default)]` | Field absent from CLI; used for positional/config-only values |
| `#[config_only]` | `field: Option<T>`, default `None` | Config-only, no CLI flag |
| *(none)* | Not in config | CLI-only; auto-added to `excluded_args()` |
| `#[shared(registry)]` | Generates `apply_registry_overrides` | Used on flattened `RegistryArgs` |
| `#[shared(policy)]` | Generates `apply_policy_overrides` | Used on flattened `PolicyArgs` |
| `#[shared(diagnostic)]` | Generates `apply_diagnostic_overrides` | Used on flattened `DiagnosticArgs` |

### Defining defaults: `#[config(default = ...)]` not `#[arg(default_value = ...)]`

**Never use clap's `#[arg(default_value = "...")]` on a field that is also annotated with `#[config(...)]`.**

The three-layer merge works because `apply_overrides` uses `override_if_set!`, which only overwrites the config value when the CLI field is `Some`. If you attach a clap default, clap populates the field unconditionally, making it always `Some` — so the CLI layer wins over `.weaver.toml` every time, silently ignoring the config file.

```rust
// CORRECT: default lives in the config layer
#[arg(long)]
#[config(default = "text")]
pub format: Option<String>,

// WRONG: clap default means CLI always wins, .weaver.toml is ignored
#[arg(long, default_value = "text")]   // ← do not do this
#[config(default = "text")]
pub format: Option<String>,
```

The `#[config(default = "value")]` annotation generates the `Default` impl for `XxxConfig`, placing the default in layer 1 (hardcoded defaults) where it belongs. The CLI arg stays `Option<T>` with no clap default so it only overrides when the user explicitly passes the flag.

Add `no_policy` to `#[weaver_command(...)]` for commands that don't use the policy engine (e.g. `#[weaver_command(section = "stats", no_policy)]`).

### 2. Write the command function

```rust
pub(crate) fn command(
    args: &RegistryMyCommandArgs,
    cfg: Option<&WeaverConfig>,
    auth: &HttpAuthResolver,
) -> Result<ExitDirectives, DiagnosticMessages> {
    let cmd_config = load_config(args, cfg);
    // cmd_config.config   → MyCommandConfig (merged defaults + toml + CLI)
    // cmd_config.registry → EffectiveRegistryConfig
    // cmd_config.policy   → EffectivePolicyConfig
    ...
}
```

### 3. Register in `src/registry/mod.rs`

```rust
mod my_command;
// ...
enum RegistrySubCommand {
    // ...
    MyCommand(my_command::RegistryMyCommandArgs),
}
// ...
RegistrySubCommand::MyCommand(args) => CmdResult::new(
    my_command::command(args, cfg, auth),
    args.diagnostic.to_effective(cfg),
),
```

### 4. Update the JSON schema

Add the new Config type to `WeaverConfigSchema` in `src/registry/json_schema.rs`:

```rust
struct WeaverConfigSchema {
    // ... existing fields ...
    pub my_command: super::my_command::MyCommandConfig,
}
```

Then regenerate `schemas/weaver-config.json`:

```sh
cargo run -- registry json-schema --json-schema weaver-config -o schemas/weaver-config.json
```

### 5. Add the consistency test

```rust
#[cfg(test)]
mod tests {
    #[test]
    fn test_config_cli_consistency() {
        use crate::registry::tests::assert_config_cli_consistency;
        assert_config_cli_consistency::<RegistryMyCommandArgs>();
    }
}
```

This test verifies that every field in `MyCommandConfig` has a corresponding CLI arg (or is listed in `config_only_fields()`), and every CLI arg is either covered by the config or listed in `excluded_args()`. It runs automatically as part of `cargo nextest run`.

### Special cases

- **`SocketAddr` fields**: the macro automatically adds `#[schemars(with = "String")]` so the JSON schema renders it as a string.
- **Template paths** (`Option<String>` pointing to a directory or archive): parse via `VirtualDirectoryPath::from_str` in the command body — a `.zip` suffix is treated as a local archive, local paths become `LocalFolder`, and HTTP(S) URLs become remote sources.
- **Custom template context**: if your command generates a custom context struct (rather than the standard registry template schema), build it explicitly in your `match resolved { ... }` arms instead of calling `v.template_schema()`. See `src/registry/stats.rs` for an example.

## Policy finding filters

Policy checks share ID exclusion and scope matching with
[live-check finding filters](../weaver_live_check/README.md#finding-filters):

```toml
[[policy.finding_filters]]
exclude = ["compatibility_entity_missing"]
signal_type = "entity"
signal_names = ["device*"]
```

The `exclude` list contains finding IDs to suppress. Optional `signal_type`,
`signal_names`, and `context` narrow the scope; all supplied scopes must match.
Signal names support glob patterns and match the finding's `signal_name`.
A name-scoped rule does not match findings without a signal name.

Context matches supplied keys exactly and permits additional keys in the finding.
For attribute findings, use context fields emitted by that policy:

```toml
[[policy.finding_filters]]
exclude = ["compatibility_removed_attribute"]
context = { attribute_key = "example.retired" }
```

Unknown filter fields and invalid glob patterns are rejected.
Schema errors and policy evaluation errors cannot be filtered.

These settings use the normal `.weaver.toml` discovery and `--config` selection.
