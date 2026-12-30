// SPDX-License-Identifier: Apache-2.0

//! Commands to manage a semantic convention registry.

use std::path::PathBuf;

use clap::{Args, Subcommand};
use emit::RegistryEmitArgs;
use miette::Diagnostic;
use serde::Serialize;

use crate::registry::diff::RegistryDiffArgs;
use crate::registry::generate::RegistryGenerateArgs;
use crate::registry::infer::RegistryInferArgs;
use crate::registry::json_schema::RegistryJsonSchemaArgs;
use crate::registry::live_check::RegistryLiveCheckArgs;
use crate::registry::mcp::RegistryMcpArgs;
use crate::registry::package::RegistryPackageArgs;
use crate::registry::resolve::RegistryResolveArgs;
use crate::registry::search::RegistrySearchArgs;
use crate::registry::stats::RegistryStatsArgs;
use crate::registry::update_markdown::RegistryUpdateMarkdownArgs;
use crate::CmdResult;
use check::RegistryCheckArgs;
use weaver_common::diagnostic::{DiagnosticMessage, DiagnosticMessages};
use weaver_common::http_auth::HttpAuthResolver;
use weaver_common::log_warn;
use weaver_common::vdir::{VirtualDirectory, VirtualDirectoryLoader, VirtualDirectoryPath};
use weaver_common::CountLimit;
use weaver_config::{
    CliOverrides, CommandConfig, EffectivePolicyConfig, EffectiveRegistryConfig,
    EffectiveResolveConfig,
};
use weaver_live_check::advice::AdvicePolicySource;

mod check;
mod diff;
mod emit;
mod generate;
mod infer;
mod json_schema;
mod live_check;
mod mcp;
mod otlp;
mod package;
mod resolve;
mod search;
mod stats;
mod update_markdown;

/// Errors emitted by the `registry` sub-commands
#[derive(thiserror::Error, Debug, Serialize, Diagnostic)]
#[non_exhaustive]
pub enum Error {
    /// Invalid parameter passed to the command line
    #[error("The parameter `--param {param}` is invalid. {error}")]
    InvalidParam { param: String, error: String },

    /// Invalid params file passed to the command line
    #[error("The params file `{params_file}` is invalid. {error}")]
    InvalidParams { params_file: PathBuf, error: String },

    #[error(transparent)]
    Schema(#[from] weaver_resolved_schema::error::Error),

    /// Packaging requires a v2 registry
    #[error("Packaging is only supported for v2 registries. Pass `--v2` to enable v2 schema.")]
    PackagingRequiresV2,

    /// Packaging requires a manifest file
    #[error("Registry `{registry}` does not contain a manifest file")]
    PackagingRequiresManifest { registry: String },

    /// Failed to write an output file during packaging
    #[error("Failed to write output file `{path}`: {error}")]
    OutputWrite { path: PathBuf, error: String },

    /// A matcher's `when` failed to evaluate on at least one sample.
    #[error("Matcher `{id}` errored on {count} sample(s). First error: {error}")]
    #[diagnostic(severity(warning))]
    MatcherFailedAtRuntime {
        id: String,
        count: u64,
        error: String,
    },

    /// A matcher applied to no samples.
    #[error("Matcher `{id}` applied to no samples.")]
    #[diagnostic(severity(warning))]
    MatcherNeverFired { id: String },

    /// The registry coverage is below `coverage.fail_below`.
    #[error("Registry coverage {coverage:.3} is below {threshold}. Not seen: {unseen}")]
    CoverageBelowThreshold {
        coverage: f32,
        threshold: f32,
        unseen: String,
    },

    /// Configuration error (loading or parsing `.weaver.toml`)
    #[error("{error}")]
    Config { error: String },

    /// Annotation filter compilation or evaluation failed during packaging.
    #[error(
        "Annotation filter failed{target}: {error}",
        target = .target.as_ref().map(|t| format!(" on {t}")).unwrap_or_default()
    )]
    InvalidAnnotationFilter {
        target: Option<String>,
        #[source]
        error: Box<weaver_forge::error::Error>,
    },

    /// Finding logs would go to the run's own OTLP listener.
    #[error(
        "--emit-otlp-logs would send findings to `{endpoint}`, which is this run's own OTLP \
         listener on {listener}. Each finding would be checked again and make new findings. \
         Set --otlp-logs-endpoint (or OTEL_EXPORTER_OTLP_LOGS_ENDPOINT) to a different receiver."
    )]
    EmitLoop { endpoint: String, listener: String },
}

impl From<Error> for DiagnosticMessages {
    fn from(error: Error) -> Self {
        DiagnosticMessages::new(vec![DiagnosticMessage::new(error)])
    }
}

/// Parameters for the `registry` command
#[derive(Debug, Args)]
pub struct RegistryCommand {
    /// Define the sub-commands for the `registry` command
    #[clap(subcommand)]
    pub command: RegistrySubCommand,
}

/// Sub-commands to manage a `registry`.
#[derive(Debug, Subcommand)]
#[clap(verbatim_doc_comment)]
#[allow(clippy::large_enum_variant)]
pub enum RegistrySubCommand {
    /// Validates a semantic convention registry.
    ///
    /// The validation process for a semantic convention registry involves several steps:
    /// - Loading the semantic convention specifications from a local directory or a git repository.
    /// - Parsing the loaded semantic convention specifications.
    /// - Resolving references and extends clauses within the specifications.
    /// - Checking compliance with specified Rego policies, if provided.
    ///
    /// Note: The `-d` and `--registry-git-sub-dir` options are only used when the registry is a Git URL otherwise these options are ignored.
    ///
    /// The process exits with a code of 0 if the registry validation is successful.
    #[clap(verbatim_doc_comment)]
    Check(RegistryCheckArgs),
    /// Generates artifacts from a semantic convention registry.
    ///
    /// Rego policies present in the registry or specified using -p or --policy will be automatically validated by the policy engine before the artifact generation phase.
    ///
    /// Note: The `-d` and `--registry-git-sub-dir` options are only used when the registry is a Git URL otherwise these options are ignored.
    ///
    /// The process exits with a code of 0 if the generation is successful.
    #[clap(verbatim_doc_comment)]
    Generate(RegistryGenerateArgs),
    /// DEPRECATED - Resolves a semantic convention registry. This command is deprecated and will be removed in a future version.
    /// Please use 'weaver registry generate' or 'weaver registry package' instead.
    #[clap(verbatim_doc_comment)]
    Resolve(RegistryResolveArgs),
    /// DEPRECATED - Searches a registry. This command is deprecated and will be removed in a future version.
    /// It is not compatible with V2 schema. Please search the generated documentation instead.
    Search(RegistrySearchArgs),
    /// Calculate a set of general statistics on a semantic convention registry.
    Stats(RegistryStatsArgs),
    /// Update markdown files that contain markers indicating the templates used to update the specified sections.
    UpdateMarkdown(RegistryUpdateMarkdownArgs),
    /// Generate the JSON Schema of the resolved registry documents consumed by the template generator and the policy engine.
    ///
    /// The produced JSON Schema can be used to generate documentation of the resolved registry format or to generate code in your language of choice if you need to interact with the resolved registry format for any reason.
    #[clap(verbatim_doc_comment)]
    JsonSchema(RegistryJsonSchemaArgs),
    /// Generate a diff between two versions of a semantic convention registry.
    ///
    /// This diff can then be rendered in multiple formats:
    /// - a console-friendly format (default: ansi),
    /// - a structured document in JSON format,
    /// - ...
    #[clap(verbatim_doc_comment)]
    Diff(RegistryDiffArgs),

    /// Emits a semantic convention registry as example signals to your OTLP receiver.
    ///
    /// This uses the standard OpenTelemetry SDK, defaulting to OTLP gRPC on localhost:4317.
    #[clap(verbatim_doc_comment)]
    Emit(RegistryEmitArgs),
    /// Perform a live check on sample telemetry by comparing it to a semantic convention registry.
    ///
    /// Includes: Flexible input ingestion, configurable assessment, and template-based output.
    #[clap(verbatim_doc_comment)]
    LiveCheck(RegistryLiveCheckArgs),

    /// Run an MCP (Model Context Protocol) server for the semantic convention registry.
    ///
    /// This server exposes the registry to LLMs, enabling natural language
    /// queries for finding and understanding semantic conventions while writing
    /// instrumentation code.
    ///
    /// The server communicates over stdio using JSON-RPC.
    #[clap(verbatim_doc_comment)]
    Mcp(RegistryMcpArgs),

    /// Generates a schema file by inferring the schema from a OTLP message.
    #[clap(verbatim_doc_comment)]
    Infer(RegistryInferArgs),

    /// Packages a semantic convention registry into a self-contained artifact.
    #[clap(verbatim_doc_comment)]
    Package(RegistryPackageArgs),
}

/// Set of parameters used to specify a semantic convention registry.
///
/// All fields are `Option` so we can distinguish "user set this on the CLI"
/// from "use the default".
#[derive(Args, Debug, Clone, Default)]
pub struct RegistryArgs {
    /// Local folder, Git repo URL, or Git archive URL of the semantic
    /// convention registry. For Git URLs, a reference can be specified
    /// using the `@refspec` syntax and a sub-folder can be specified
    /// using the `[sub-folder]` syntax after the URL.
    /// [default: `https://github.com/open-telemetry/semantic-conventions.git[model]`]
    #[arg(short = 'r', long)]
    pub registry: Option<VirtualDirectoryPath>,

    /// Boolean flag to specify whether to follow symlinks when loading the registry.
    /// A bare `--follow-symlinks` means `true`; use the `=` form (e.g.
    /// `--follow-symlinks=false`) to override a `.weaver.toml` value from the CLI.
    /// [default: false]
    #[arg(short = 's', long, num_args = 0..=1, default_missing_value = "true", require_equals = true)]
    pub(crate) follow_symlinks: Option<bool>,

    /// Boolean flag to include signals and attributes defined in dependency registries,
    /// even if they are not explicitly referenced in the current (custom) registry.
    /// A bare `--include-unreferenced` means `true`; use the `=` form (e.g.
    /// `--include-unreferenced=false`) to override a `.weaver.toml` value from the CLI.
    /// [default: false]
    #[arg(long, num_args = 0..=1, default_missing_value = "true", require_equals = true)]
    pub(crate) include_unreferenced: Option<bool>,

    /// Whether or not to output version 2 of the schema.
    /// Note: this will impact both output to templates *and* policies.
    /// A bare `--v2` means `true`; use the `=` form (e.g. `--v2=false`) to
    /// override a `.weaver.toml` value from the CLI.
    /// [default: false]
    #[arg(long, num_args = 0..=1, default_missing_value = "true", require_equals = true)]
    pub v2: Option<bool>,

    /// Maximum size accepted when reading a single semantic convention YAML file.
    /// Accepts integer bytes, unit suffixes (e.g. `64MiB`, `128MiB`),
    /// or `unlimited` / `0` to disable. [default: 64MiB]
    #[arg(long, value_name = "SIZE")]
    pub max_yaml_file_size: Option<weaver_common::vdir::ByteSizeLimit>,

    /// Maximum number of warnings propagated across dependency loading.
    /// Accepts a positive integer or `unlimited` / `0` to disable. [default: 10000]
    #[arg(long, value_name = "COUNT")]
    pub max_dependency_warnings: Option<CountLimit>,
}

impl RegistryArgs {
    /// Field names to list in `excluded_args()` for any command that
    /// flattens `RegistryArgs`.
    pub const EXCLUDED_ARGS: &[&str] = &[
        "registry",
        "follow_symlinks",
        "include_unreferenced",
        "v2",
        "max_yaml_file_size",
        "max_dependency_warnings",
    ];

    /// Apply CLI overrides (layer 3) onto an effective registry config.
    pub fn apply_to(&self, effective: &mut EffectiveRegistryConfig) {
        if let Some(r) = &self.registry {
            effective.registry = r.clone();
        }
        if let Some(v) = self.follow_symlinks {
            effective.follow_symlinks = v;
        }
        if let Some(v) = self.include_unreferenced {
            effective.include_unreferenced = v;
        }
        if let Some(v) = self.v2 {
            effective.v2 = v;
        }
        if let Some(limit) = self.max_yaml_file_size {
            effective.max_yaml_file_size = limit;
        }
        if let Some(limit) = self.max_dependency_warnings {
            effective.max_dependency_warnings = limit.as_count();
        }
    }
}

/// Set of common parameters used for policy checks.
///
/// All fields are `Option` so we can distinguish "user set this on the CLI"
/// from "use the default".
#[derive(Args, Debug, Clone, Default)]
pub struct PolicyArgs {
    /// Optional list of policy files or directories to check against the files of the semantic
    /// convention registry.  If a directory is provided all `.rego` files in the directory will be
    /// loaded.
    #[arg(short = 'p', long = "policy")]
    pub policies: Option<Vec<VirtualDirectoryPath>>,

    /// Skip the policy checks.
    /// A bare `--skip-policies` means `true`; use the `=` form (e.g.
    /// `--skip-policies=false`) to override a `.weaver.toml` value from the CLI.
    /// [default: false]
    #[arg(long, num_args = 0..=1, default_missing_value = "true", require_equals = true)]
    pub skip_policies: Option<bool>,

    /// Display the policy coverage report (useful for debugging).
    /// A bare `--display-policy-coverage` means `true`; use the `=` form (e.g.
    /// `--display-policy-coverage=false`) to override a `.weaver.toml` value from the CLI.
    /// [default: false]
    #[arg(long, num_args = 0..=1, default_missing_value = "true", require_equals = true)]
    pub display_policy_coverage: Option<bool>,

    /// Maximum wall-clock execution duration for Rego policy evaluation.
    /// Accepts duration strings (e.g. `30s`, `500ms`, `2m`), integer seconds,
    /// or `unlimited` / `0` to disable. [default: 30s]
    #[arg(long, value_name = "DURATION")]
    pub policy_timeout: Option<weaver_common::DurationLimit>,
}

impl PolicyArgs {
    /// Field names to list in `excluded_args()` for any command that
    /// flattens `PolicyArgs`.
    pub const EXCLUDED_ARGS: &[&str] = &[
        "policy",
        "skip_policies",
        "display_policy_coverage",
        "policy_timeout",
    ];

    /// Apply CLI overrides (layer 3) onto an effective policy config.
    pub fn apply_to(&self, effective: &mut EffectivePolicyConfig) {
        if let Some(policies) = &self.policies {
            effective.policies = policies.clone();
        }
        if let Some(v) = self.skip_policies {
            effective.skip_policies = v;
        }
        if let Some(v) = self.display_policy_coverage {
            effective.display_policy_coverage = v;
        }
        if let Some(timeout) = self.policy_timeout {
            effective.timeout = timeout;
        }
    }
}

/// Compile `[[auth]]` entries from an already-loaded [`weaver_config::WeaverConfig`]
/// into an [`HttpAuthResolver`].
#[must_use]
pub fn auth_resolver_from_config(config: Option<&weaver_config::WeaverConfig>) -> HttpAuthResolver {
    match config {
        Some(c) => weaver_config::build_auth_resolver(&c.auth),
        None => HttpAuthResolver::empty(),
    }
}

/// Resolve `.weaver.toml` for the invocation: use `--config` if the user set
/// one, otherwise walk up from the current working directory.
///
/// Returns `Ok(None)` when no config is found (neither flag nor discovery
/// produced a path) — missing is not an error. `Err(...)` only on I/O or
/// parse failure.
pub fn resolve_weaver_config(
    explicit_path: Option<&std::path::Path>,
) -> Result<Option<weaver_config::WeaverConfig>, DiagnosticMessages> {
    if let Some(path) = explicit_path {
        let wc = weaver_config::load(path).map_err(|e| {
            DiagnosticMessages::from(Error::Config {
                error: e.to_string(),
            })
        })?;
        log_warn(format!("Experimental! - Found config: {}", path.display()));
        return Ok(Some(wc));
    }
    let cwd = std::env::current_dir().map_err(|e| {
        DiagnosticMessages::from(Error::Config {
            error: format!("Failed to get current directory: {e}"),
        })
    })?;
    match weaver_config::discover_and_load(&cwd).map_err(|e| {
        DiagnosticMessages::from(Error::Config {
            error: e.to_string(),
        })
    })? {
        Some((path, wc)) => {
            log_warn(format!("Experimental! - Found config: {}", path.display()));
            Ok(Some(wc))
        }
        None => Ok(None),
    }
}

/// Layer all configuration for a command: defaults → `.weaver.toml` → CLI overrides.
///
/// Returns a [`CommandConfig`] with command-specific config plus effective registry,
/// policy, and diagnostic settings.
///
/// # Errors
///
/// Returns an error when the command's section in `.weaver.toml` is present but
/// does not deserialize.
pub fn load_config<A: CliOverrides>(
    args: &A,
    weaver_config: Option<&weaver_config::WeaverConfig>,
) -> Result<CommandConfig<A::Config>, DiagnosticMessages> {
    // Command-specific config section
    let mut config = match weaver_config {
        Some(wc) => A::extract_config(wc).map_err(|e| {
            DiagnosticMessages::from(Error::Config {
                error: e.to_string(),
            })
        })?,
        None => A::Config::default(),
    };
    args.apply_overrides(&mut config);

    // Registry: default → config → CLI
    let mut registry = EffectiveRegistryConfig::default();
    if let Some(wc) = weaver_config {
        registry.layer_config(&wc.registry);
    }
    args.apply_registry_overrides(&mut registry);

    // Policy: default → config → CLI (skip if command doesn't use policy)
    let policy = if A::uses_policy() {
        let mut p = EffectivePolicyConfig::default();
        if let Some(wc) = weaver_config {
            p.layer_config(&wc.policy);
        }
        args.apply_policy_overrides(&mut p);
        p
    } else {
        EffectivePolicyConfig::skip_all()
    };

    // Resolution: default → config
    let mut resolve = EffectiveResolveConfig::default();
    if let Some(wc) = weaver_config {
        resolve.layer_config(&wc.resolve);
    }

    Ok(CommandConfig {
        config,
        registry,
        policy,
        resolve,
    })
}

/// Merge the project-level `[template]` settings from `.weaver.toml` into a
/// template package's forge configuration (loaded from `weaver.yaml`).
/// The project configuration is additive for JQ modules and merged according
/// to each setting's existing semantics for acronyms and text maps.
pub(crate) fn apply_template_config(
    config: &mut weaver_forge::config::WeaverConfig,
    weaver_config: Option<&weaver_config::WeaverConfig>,
) {
    if let Some(wc) = weaver_config {
        config.merge_acronyms(wc.template.acronyms.clone());
        config.merge_text_maps(wc.template.text_maps.clone());
        config.merge_jq_modules(wc.template.jq_modules.clone());
    }
}

/// Manage a semantic convention registry and return the exit code.
///
/// The dispatcher in `main.rs` loads `.weaver.toml` (via the global
/// `--config` flag or cwd discovery) and the [`VirtualDirectoryLoader`]; both are
/// threaded into every subcommand here.
pub fn semconv_registry(
    command: &RegistryCommand,
    cfg: Option<&weaver_config::WeaverConfig>,
    vdir_loader: &VirtualDirectoryLoader,
) -> CmdResult {
    match &command.command {
        RegistrySubCommand::Check(args) => CmdResult::new(
            check::command(args, cfg, vdir_loader),
            args.diagnostic.to_effective(cfg),
        ),
        RegistrySubCommand::Generate(args) => CmdResult::new(
            generate::command(args, cfg, vdir_loader),
            args.diagnostic.to_effective(cfg),
        ),
        RegistrySubCommand::Stats(args) => CmdResult::new(
            stats::command(args, cfg, vdir_loader),
            args.diagnostic.to_effective(cfg),
        ),
        RegistrySubCommand::Resolve(args) => CmdResult::new(
            resolve::command(args, cfg, vdir_loader),
            args.diagnostic.to_effective(cfg),
        ),
        RegistrySubCommand::Search(args) => CmdResult::new(
            search::command(args, cfg, vdir_loader),
            args.diagnostic.to_effective(cfg),
        ),
        RegistrySubCommand::UpdateMarkdown(args) => CmdResult::new(
            update_markdown::command(args, cfg, vdir_loader),
            args.diagnostic.to_effective(cfg),
        ),
        RegistrySubCommand::JsonSchema(args) => CmdResult::new(
            json_schema::command(args, cfg, vdir_loader),
            args.diagnostic.to_effective(cfg),
        ),
        RegistrySubCommand::Diff(args) => CmdResult::new(
            diff::command(args, cfg, vdir_loader),
            args.diagnostic.to_effective(cfg),
        ),
        RegistrySubCommand::LiveCheck(args) => CmdResult::new(
            live_check::command(args, cfg, vdir_loader),
            args.diagnostic.to_effective(cfg),
        ),
        RegistrySubCommand::Emit(args) => CmdResult::new(
            emit::command(args, cfg, vdir_loader),
            args.diagnostic.to_effective(cfg),
        ),
        RegistrySubCommand::Mcp(args) => CmdResult::new(
            mcp::command(args, cfg, vdir_loader),
            args.diagnostic.to_effective(cfg),
        ),
        RegistrySubCommand::Infer(args) => CmdResult::new(
            infer::command(args, cfg, vdir_loader),
            args.diagnostic.to_effective(cfg),
        ),
        RegistrySubCommand::Package(args) => CmdResult::new(
            package::command(args, cfg, vdir_loader),
            args.diagnostic.to_effective(cfg),
        ),
    }
}

/// Resolves `--advice-policies` values to policy sources. The returned virtual
/// directories own the files the sources point to.
pub(crate) fn resolve_advice_policies(
    paths: &[VirtualDirectoryPath],
    vdir_loader: &VirtualDirectoryLoader,
) -> Result<(Vec<AdvicePolicySource>, Vec<VirtualDirectory>), DiagnosticMessages> {
    let mut dirs = Vec::with_capacity(paths.len());
    let sources = paths
        .iter()
        .map(|path| {
            if let Some(builtin) = AdvicePolicySource::builtin(&path.to_string())? {
                return Ok(builtin);
            }
            let dir = vdir_loader
                .open(path)
                .map_err(DiagnosticMessages::from_error)?;
            let source = AdvicePolicySource::Path(dir.path_buf());
            dirs.push(dir);
            Ok(source)
        })
        .collect::<Result<Vec<_>, DiagnosticMessages>>()?;
    Ok((sources, dirs))
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::cli::Cli;
    use clap::CommandFactory;
    use schemars::schema_for;
    use std::collections::BTreeSet;
    use weaver_config::CliOverrides;

    /// Collect all leaf property names from a JSON schema value, flattening
    /// nested objects. For nested objects like `otlp.grpc_port`, produces
    /// `otlp_grpc_port`. Resolves `$ref` pointers against the root schema.
    fn schema_field_names(
        value: &serde_json::Value,
        root: &serde_json::Value,
        prefix: &str,
        out: &mut BTreeSet<String>,
    ) {
        let Some(obj) = value.as_object() else {
            return;
        };
        let Some(properties) = obj.get("properties").and_then(|v| v.as_object()) else {
            return;
        };
        for (name, sub_schema) in properties {
            let full_name = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}_{name}")
            };
            // Resolve $ref if present (e.g. "#/$defs/LiveCheckOtlpConfig")
            let resolved = sub_schema
                .as_object()
                .and_then(|o| o.get("$ref"))
                .and_then(|r| r.as_str())
                .and_then(|ref_path| {
                    let path = ref_path.strip_prefix("#/")?;
                    let mut current = root;
                    for segment in path.split('/') {
                        current = current.get(segment)?;
                    }
                    Some(current)
                })
                .unwrap_or(sub_schema);

            let is_nested = resolved
                .as_object()
                .and_then(|o| o.get("properties"))
                .is_some();
            if is_nested {
                schema_field_names(resolved, root, &full_name, out);
            } else {
                let _ = out.insert(full_name);
            }
        }
    }

    /// Assert that every config field has a corresponding CLI arg and vice versa
    /// for a given `CliOverrides` implementor.
    ///
    /// Uses schemars `JsonSchema` to discover config fields and clap `CommandFactory`
    /// to discover CLI args. The mapping metadata comes from the `CliOverrides` trait
    /// methods: `config_only_fields()`, `excluded_args()`, and `field_mappings()`.
    ///
    /// This is fully automatic — adding a config field or CLI arg without the
    /// corresponding counterpart causes a test failure with no manual test upkeep.
    pub(crate) fn assert_config_cli_consistency<A: CliOverrides>() {
        let config_only: BTreeSet<&str> = A::config_only_fields().iter().copied().collect();
        let excluded: BTreeSet<&str> = A::excluded_args().iter().copied().collect();
        let name_mappings = A::field_mappings();

        // Extract config field names from the JSON schema
        let schema = schema_for!(A::Config);
        let root = schema.as_value();
        let mut config_fields = BTreeSet::new();
        schema_field_names(root, root, "", &mut config_fields);

        // Extract CLI arg names from clap introspection
        let cmd = Cli::command();
        let registry_cmd = cmd
            .get_subcommands()
            .find(|c| c.get_name() == "registry")
            .expect("registry subcommand");
        let sub_cmd = registry_cmd
            .get_subcommands()
            .find(|c| c.get_name() == A::SUBCOMMAND)
            .unwrap_or_else(|| panic!("subcommand '{}' not found", A::SUBCOMMAND));
        let cli_args: BTreeSet<String> = sub_cmd
            .get_arguments()
            .filter_map(|arg| arg.get_long())
            .map(|name| name.replace('-', "_"))
            .collect();

        // Map config field names to their CLI equivalents
        let mapped_config: BTreeSet<String> = config_fields
            .iter()
            .filter(|f| !config_only.contains(f.as_str()))
            .map(|f| {
                name_mappings
                    .iter()
                    .find(|m| m.config_name == f.as_str())
                    .map_or_else(|| f.clone(), |m| m.cli_name.to_owned())
            })
            .collect();

        let cli_comparable: BTreeSet<String> = cli_args
            .iter()
            .filter(|a| !excluded.contains(a.as_str()))
            .cloned()
            .collect();

        let missing_cli: Vec<_> = mapped_config.difference(&cli_comparable).collect();
        let missing_config: Vec<_> = cli_comparable.difference(&mapped_config).collect();

        assert!(
            missing_cli.is_empty(),
            "[{cmd}] Config fields without CLI args: {missing_cli:?}\n\
             Add a CLI arg, or list in `config_only_fields()`/`field_mappings()`.",
            cmd = A::SUBCOMMAND,
        );
        assert!(
            missing_config.is_empty(),
            "[{cmd}] CLI args without config fields: {missing_config:?}\n\
             Add a config field, or list in `excluded_args()`.",
            cmd = A::SUBCOMMAND,
        );
    }

    #[test]
    fn max_yaml_file_size_config_and_cli_override() {
        use crate::registry::RegistryCommand;
        use clap::Parser;

        let temp_cfg = tempfile::NamedTempFile::new().expect("temp config file");
        std::fs::write(
            temp_cfg.path(),
            r#"
[registry]
max_yaml_file_size = "16MiB"
"#,
        )
        .expect("write temp config");
        let wc = weaver_config::load(temp_cfg.path()).expect("load config");

        let cli = Cli::try_parse_from(["weaver", "registry", "check"]).expect("parse check");
        let Some(crate::cli::Commands::Registry(RegistryCommand {
            command: crate::registry::RegistrySubCommand::Check(args),
        })) = cli.command
        else {
            panic!("expected registry check");
        };
        let effective = crate::registry::load_config(&args, Some(&wc)).expect("load effective");
        assert_eq!(
            effective.registry.max_yaml_file_size.as_bytes(),
            Some(16 * 1024 * 1024)
        );

        let cli_unlimited = Cli::try_parse_from([
            "weaver",
            "registry",
            "check",
            "--max-yaml-file-size",
            "unlimited",
        ])
        .expect("parse unlimited check");
        let Some(crate::cli::Commands::Registry(RegistryCommand {
            command: crate::registry::RegistrySubCommand::Check(args_unlimited),
        })) = cli_unlimited.command
        else {
            panic!("expected registry check");
        };
        let effective_unlimited =
            crate::registry::load_config(&args_unlimited, Some(&wc)).expect("load unlimited");
        assert_eq!(
            effective_unlimited.registry.max_yaml_file_size.as_bytes(),
            None
        );
    }

    #[test]
    fn test_cli_parses_max_dependency_warnings_and_layers_over_config() {
        use super::RegistrySubCommand;
        use clap::Parser;
        use weaver_common::CountLimit;
        use weaver_config::DEFAULT_MAX_DEPENDENCY_WARNINGS;

        let cli = Cli::try_parse_from([
            "weaver",
            "registry",
            "check",
            "--max-dependency-warnings",
            "unlimited",
        ])
        .expect("expected --max-dependency-warnings unlimited to parse");
        let crate::cli::Commands::Registry(registry_cmd) = cli.command.expect("command set") else {
            panic!("expected registry command");
        };
        let RegistrySubCommand::Check(check_args) = registry_cmd.command else {
            panic!("expected check command");
        };

        let default_cli = Cli::try_parse_from(["weaver", "registry", "check"])
            .expect("expected bare registry check to parse");
        let crate::cli::Commands::Registry(default_reg_cmd) =
            default_cli.command.expect("command set")
        else {
            panic!("expected registry command");
        };
        let RegistrySubCommand::Check(default_args) = default_reg_cmd.command else {
            panic!("expected check command");
        };

        // Default: 10000
        let default_cmd =
            super::load_config(&default_args, None).expect("default load_config succeeds");
        assert_eq!(
            default_cmd.registry.max_dependency_warnings,
            Some(DEFAULT_MAX_DEPENDENCY_WARNINGS)
        );

        // Config layer: custom integer
        let mut wc = weaver_config::WeaverConfig::default();
        wc.registry.max_dependency_warnings = Some(CountLimit(Some(42)));
        let cfg_cmd =
            super::load_config(&default_args, Some(&wc)).expect("config load_config succeeds");
        assert_eq!(cfg_cmd.registry.max_dependency_warnings, Some(42));

        // CLI layer: unlimited overrides config
        let cli_cmd = super::load_config(&check_args, Some(&wc)).expect("cli load_config succeeds");
        assert_eq!(cli_cmd.registry.max_dependency_warnings, None);
    }

    #[test]
    fn policy_timeout_config_and_cli_override() {
        use crate::registry::RegistryCommand;
        use clap::Parser;
        use std::time::Duration;

        let temp_cfg = tempfile::NamedTempFile::new().expect("temp config file");
        std::fs::write(
            temp_cfg.path(),
            r#"
[policy]
timeout = "2m"
"#,
        )
        .expect("write temp config");
        let wc = weaver_config::load(temp_cfg.path()).expect("load config");

        let cli = Cli::try_parse_from(["weaver", "registry", "check"]).expect("parse check");
        let Some(crate::cli::Commands::Registry(RegistryCommand {
            command: crate::registry::RegistrySubCommand::Check(args),
        })) = cli.command
        else {
            panic!("expected registry check");
        };
        let effective = crate::registry::load_config(&args, Some(&wc)).expect("load effective");
        assert_eq!(
            effective.policy.timeout.as_duration(),
            Some(Duration::from_secs(120))
        );

        let cli_unlimited = Cli::try_parse_from([
            "weaver",
            "registry",
            "check",
            "--policy-timeout",
            "unlimited",
        ])
        .expect("parse unlimited check");
        let Some(crate::cli::Commands::Registry(RegistryCommand {
            command: crate::registry::RegistrySubCommand::Check(args_unlimited),
        })) = cli_unlimited.command
        else {
            panic!("expected registry check");
        };
        let effective_unlimited =
            crate::registry::load_config(&args_unlimited, Some(&wc)).expect("load unlimited");
        assert_eq!(effective_unlimited.policy.timeout.as_duration(), None);
    }
}
