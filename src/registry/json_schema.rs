// SPDX-License-Identifier: Apache-2.0

//! Generate the JSON Schema of the resolved registry documents consumed by the template generator
//! and the policy engine.

use crate::{DiagnosticArgs, ExitDirectives};
use clap::{Args, ValueEnum};
use log::info;
use schemars::{schema_for, JsonSchema};
use serde::Deserialize;
use std::path::PathBuf;
use weaver_common::diagnostic::DiagnosticMessages;
use weaver_common::vdir::VirtualDirectoryLoader;
use weaver_config::{
    AuthEntry, DiagnosticsConfig, InferConfig, LiveCheckConfig, PolicyConfig, RegistryConfig,
    ResolveConfig, TemplateConfig, VdirConfig, WeaverConfig,
};
use weaver_forge::config::Params;
use weaver_forge::v1::registry::ResolvedRegistry;
use weaver_forge::{OutputProcessor, OutputTarget};
use weaver_semconv::semconv::SemConvSpecV1;

/// Top-level Weaver configuration.
#[derive(JsonSchema, Deserialize, Default)]
#[serde(default)]
#[allow(dead_code)]
struct WeaverConfigSchema {
    pub registry: RegistryConfig,
    pub policy: PolicyConfig,
    pub diagnostics: DiagnosticsConfig,
    pub resolve: ResolveConfig,
    pub template: TemplateConfig,
    pub vdir: VdirConfig,
    pub auth: Vec<AuthEntry>,
    pub check: super::check::CheckConfig,
    pub diff: super::diff::DiffConfig,
    pub emit: super::emit::EmitConfig,
    pub generate: super::generate::GenerateConfig,
    pub infer: InferConfig,
    #[serde(rename = "live-check")]
    pub live_check: LiveCheckConfig,
    pub mcp: super::mcp::McpConfig,
    pub package: super::package::PackageConfig,
    pub serve: crate::serve::ServeConfig,
    pub stats: super::stats::StatsConfig,
    #[serde(rename = "update-markdown")]
    pub update_markdown: super::update_markdown::UpdateMarkdownConfig,
}

/// Parameters for the `registry json-schema` sub-command
#[derive(Debug, Args)]
pub struct RegistryJsonSchemaArgs {
    /// The type of JSON schema to generate
    #[arg(short, long, value_enum, default_value_t = JsonSchemaType::ResolvedRegistry)]
    json_schema: JsonSchemaType,

    /// Output file to write the JSON schema to
    /// If not specified, the JSON schema is printed to stdout
    #[arg(short, long)]
    output: Option<PathBuf>,

    /// Parameters to specify the diagnostic format.
    #[command(flatten)]
    pub diagnostic: DiagnosticArgs,
}

/// The type of JSON schema to generate.
#[derive(Debug, Clone, ValueEnum)]
pub enum JsonSchemaType {
    /// The JSON schema of a resolved registry.
    ResolvedRegistry,
    /// The JSON schema of a semantic convention group.
    SemconvGroup,
    /// The JSON schema of the V2 definition.
    SemconvDefinitionV2,
    /// The JSON schema of the V2 resolved registry.
    ResolvedRegistryV2,
    /// The JSON schema we send to Rego / Jinja.
    MaterializedRegistryV2,
    /// The JSON schema of the diff
    Diff,
    /// The JSON schema of the diff V2
    DiffV2,
    /// The JSON schema of the publication manifest produced by `weaver registry package`.
    PublicationManifestV2,
    /// Definition manifest describing unpublished registry.
    DefinitionManifestV2,
    /// The JSON schema of a policy finding returned by Rego policies.
    PolicyFinding,
    /// The JSON schema of the `input` of `live_check_advice` Rego policies for a v1 registry.
    LiveCheckAdviceInput,
    /// The JSON schema of the `input` of `live_check_advice` Rego policies for a v2 registry.
    LiveCheckAdviceInputV2,
    /// The JSON schema of the `.weaver.toml` configuration file.
    WeaverConfig,
}

/// Generate the JSON Schema of a ResolvedRegistry and write the JSON schema to a
/// file or print it to stdout.
pub(crate) fn command(
    args: &RegistryJsonSchemaArgs,
    _cfg: Option<&WeaverConfig>,
    _vdir_loader: &VirtualDirectoryLoader,
) -> Result<ExitDirectives, DiagnosticMessages> {
    let json_schema = match args.json_schema {
        JsonSchemaType::ResolvedRegistry => schema_for!(ResolvedRegistry),
        JsonSchemaType::SemconvGroup => schema_for!(SemConvSpecV1),
        JsonSchemaType::SemconvDefinitionV2 => weaver_semconv::v2::SemConvSpecV2::output_schema(),
        JsonSchemaType::ResolvedRegistryV2 => {
            schema_for!(weaver_resolved_schema::v2::ResolvedTelemetrySchema)
        }
        JsonSchemaType::MaterializedRegistryV2 => {
            schema_for!(weaver_forge::v2::registry::ForgeResolvedRegistry)
        }
        JsonSchemaType::Diff => schema_for!(weaver_version::schema_changes::SchemaChanges),
        JsonSchemaType::DiffV2 => schema_for!(weaver_version::v2::SchemaChanges),
        JsonSchemaType::DefinitionManifestV2 => {
            schema_for!(weaver_semconv::v2::manifest::DefinitionRegistryManifest)
        }
        JsonSchemaType::PublicationManifestV2 => {
            schema_for!(weaver_semconv::v2::manifest::PublicationRegistryManifest)
        }
        JsonSchemaType::PolicyFinding => schema_for!(weaver_checker::PolicyFinding),
        JsonSchemaType::LiveCheckAdviceInput => {
            weaver_live_check::advice::LiveCheckAdviceInputV1::json_schema()
        }
        JsonSchemaType::LiveCheckAdviceInputV2 => {
            weaver_live_check::advice::LiveCheckAdviceInputV2::json_schema()
        }
        JsonSchemaType::WeaverConfig => schema_for!(WeaverConfigSchema),
    };

    if let Some(p) = &args.output {
        info!("Writing JSON schema to `{}`", p.display());
    }
    let target = OutputTarget::from_optional_file(args.output.as_ref());
    let mut output =
        OutputProcessor::new("json", "json_schema", None, None, target, Params::default())
            .map_err(DiagnosticMessages::from)?;
    output
        .generate(&json_schema)
        .map_err(DiagnosticMessages::from)?;

    Ok(ExitDirectives {
        exit_code: 0,
        warnings: None,
    })
}

#[cfg(test)]
mod tests {

    use crate::cli::{Cli, Commands};
    use crate::registry::json_schema::{JsonSchemaType, RegistryJsonSchemaArgs};
    use crate::registry::{RegistryCommand, RegistrySubCommand};
    use crate::run_command;
    use clap::ValueEnum;
    use std::fs;
    use tempfile::NamedTempFile;

    #[test]
    fn test_registry_json_schema() {
        for json_schema_type in JsonSchemaType::value_variants() {
            // Create a temporary file for the output
            let temp_file = NamedTempFile::new().expect("Failed to create temporary file");
            let output_path = temp_file.path().to_path_buf();

            let cli = Cli {
                debug: 0,
                quiet: false,
                future: false,
                allow_git_credentials: false,
                config: None,
                vdir_max_size: None,
                vdir_max_archive_files: None,
                template_jq_max_results: None,
                template_jq_max_output_bytes: None,
                template_jq_max_errors: None,
                command: Some(Commands::Registry(RegistryCommand {
                    command: RegistrySubCommand::JsonSchema(RegistryJsonSchemaArgs {
                        json_schema: json_schema_type.clone(),
                        output: Some(output_path.clone()),
                        diagnostic: Default::default(),
                    }),
                })),
            };

            let exit_directive = run_command(&cli);
            // The command should succeed.
            assert_eq!(exit_directive.exit_code, 0);

            // Read the content of the temp file
            let json_content =
                fs::read_to_string(output_path).expect("Failed to read temporary file");

            // Parse and validate the JSON content
            let value = serde_json::from_str::<serde_json::Value>(&json_content)
                .expect("Failed to parse JSON");

            let defs = value
                .as_object()
                .expect("Expected a JSON object")
                .get("$defs");

            assert!(defs.is_some(), "Expected a '$defs' key in the JSON schema");
        }
    }
}
