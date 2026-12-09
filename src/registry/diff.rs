// SPDX-License-Identifier: Apache-2.0

//! Generate a diff between two versions of a semantic convention registry.

use crate::registry::{load_config, RegistryArgs};
use crate::weaver::WeaverEngine;
use crate::{DiagnosticArgs, ExitDirectives};
use clap::Args;
use include_dir::{include_dir, Dir};
use log::info;
use std::path::PathBuf;
use weaver_common::diagnostic::DiagnosticMessages;
use weaver_common::jq::JqOverrides;
use weaver_common::vdir::{VirtualDirectoryLoader, VirtualDirectoryPath};
use weaver_config::{WeaverCommand, WeaverConfig};
use weaver_forge::config::Params;
use weaver_forge::{OutputProcessor, OutputTarget};
use weaver_macros::weaver_command;
use weaver_semconv::registry_repo::RegistryRepo;

/// Embedded default schema changes templates
pub(crate) static DEFAULT_DIFF_TEMPLATES: Dir<'_> = include_dir!("defaults/diff_templates");

/// Compare two versions of a semantic convention registry and report the differences.
#[weaver_command(section = "diff", no_policy)]
#[derive(Debug, Args, WeaverCommand)]
pub struct RegistryDiffArgs {
    /// Parameters to specify the semantic convention registry
    #[command(flatten)]
    #[shared(registry)]
    registry: RegistryArgs,

    /// Parameters to specify the baseline semantic convention registry
    #[arg(long)]
    baseline_registry: VirtualDirectoryPath,

    /// Format used to render the schema changes. Predefined formats are: ansi, json,
    /// and markdown.
    #[arg(long, alias = "diff-format")]
    #[config(default = "ansi")]
    format: Option<String>,

    /// Path to the directory where the schema changes templates are located.
    #[arg(long, alias = "diff-template")]
    #[config(default = "diff_templates")]
    templates: Option<PathBuf>,

    /// Path to the directory where the generated artifacts will be saved.
    /// If not specified, the diff report is printed to stdout
    #[arg(short, long)]
    #[config]
    output: Option<PathBuf>,

    /// Parameters to specify the diagnostic format.
    #[command(flatten)]
    #[shared(diagnostic)]
    pub(crate) diagnostic: DiagnosticArgs,
}

/// Generate a diff between two versions of a semantic convention registry.
pub(crate) fn command(
    args: &RegistryDiffArgs,
    cfg: Option<&WeaverConfig>,
    vdir_loader: &VirtualDirectoryLoader,
    jq_overrides: JqOverrides,
) -> Result<ExitDirectives, DiagnosticMessages> {
    let cmd_config = load_config(args, cfg)?;
    let mut diag_msgs = DiagnosticMessages::empty();
    let weaver = WeaverEngine::new(
        &cmd_config.registry,
        &cmd_config.policy,
        &cmd_config.resolve,
        vdir_loader,
    );

    info!("Weaver Registry Diff");
    info!("Checking registry `{}`", cmd_config.registry.registry);

    let registry_path = cmd_config.registry.registry.clone();
    let max_yaml_file_size = cmd_config.registry.max_yaml_file_size.as_bytes();
    let main_registry_repo = RegistryRepo::try_new_with_loader_and_limit(
        None,
        &registry_path,
        &mut vec![],
        vdir_loader,
        max_yaml_file_size,
    )?;
    let baseline_registry_repo = RegistryRepo::try_new_with_loader_and_limit(
        None,
        &args.baseline_registry,
        &mut vec![],
        vdir_loader,
        max_yaml_file_size,
    )?;

    let main_resolved = weaver.load_and_resolve_repo(main_registry_repo, &mut diag_msgs)?;
    let baseline_resolved = weaver.load_and_resolve_repo(baseline_registry_repo, &mut diag_msgs)?;
    let diff = main_resolved
        .diff(&baseline_resolved)
        .map_err(DiagnosticMessages::from_error)?;

    if diag_msgs.has_error() {
        return Err(diag_msgs);
    }

    let format = &cmd_config.config.format;
    let templates = cmd_config.config.templates;
    let target = OutputTarget::from_optional_dir(cmd_config.config.output.as_ref());
    let mut output = OutputProcessor::new_with_jq_overrides(
        format,
        "diff",
        Some(&DEFAULT_DIFF_TEMPLATES),
        Some(templates),
        target,
        Params::default(),
        jq_overrides,
    )?;

    match diff {
        crate::weaver::DiffResult::V1(d) => output.generate(d.as_template_context()),
        crate::weaver::DiffResult::V2(d) => output.generate(&d.as_template_context()),
    }
    .map_err(DiagnosticMessages::from)?;

    Ok(ExitDirectives {
        exit_code: 0,
        warnings: None,
    })
}

#[cfg(test)]
mod tests {
    use crate::cli::{Cli, Commands};
    use crate::registry::diff::RegistryDiffArgs;
    use crate::registry::{
        semconv_registry, RegistryArgs, RegistryCommand, RegistrySubCommand, VirtualDirectoryPath,
    };
    use crate::run_command;
    use std::fs::OpenOptions;
    use weaver_common::jq::JqOverrides;
    use weaver_common::vdir::VirtualDirectoryLoader;
    use weaver_version::schema_changes::SchemaChanges;

    #[test]
    fn test_config_cli_consistency() {
        use crate::registry::tests::assert_config_cli_consistency;
        assert_config_cli_consistency::<RegistryDiffArgs>();
    }

    #[test]
    fn test_registry_diff_exit_code() {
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
                command: RegistrySubCommand::Diff(RegistryDiffArgs {
                    registry: RegistryArgs {
                        registry: Some(VirtualDirectoryPath::LocalFolder {
                            path: "tests/diff/registry_head/".to_owned(),
                        }),
                        ..Default::default()
                    },
                    baseline_registry: VirtualDirectoryPath::LocalFolder {
                        path: "tests/diff/registry_baseline/".to_owned(),
                    },
                    format: Some("json".to_owned()),
                    templates: None,
                    output: None,
                    diagnostic: Default::default(),
                }),
            })),
        };

        let exit_directive = run_command(&cli);
        // The command should succeed.
        assert_eq!(exit_directive.exit_code, 0);
    }

    #[test]
    fn test_registry_diff_cmd() {
        let temp_dir = tempfile::Builder::new()
            .prefix("output")
            .tempdir()
            .expect("Failed to create temp file");

        let registry_cmd = RegistryCommand {
            command: RegistrySubCommand::Diff(RegistryDiffArgs {
                registry: RegistryArgs {
                    registry: Some(VirtualDirectoryPath::LocalFolder {
                        path: "tests/diff/registry_head/".to_owned(),
                    }),
                    ..Default::default()
                },
                baseline_registry: VirtualDirectoryPath::LocalFolder {
                    path: "tests/diff/registry_baseline/".to_owned(),
                },
                format: Some("json".to_owned()),
                templates: None,
                output: Some(temp_dir.path().to_path_buf()),
                diagnostic: Default::default(),
            }),
        };

        let cmd_result = semconv_registry(
            &registry_cmd,
            None,
            &VirtualDirectoryLoader::new(),
            JqOverrides::default(),
        );
        assert_eq!(
            cmd_result
                .command_result
                .expect("Command should complete successfully")
                .exit_code,
            0
        );

        // Read the output file and check that it contains the expected JSON.
        let output_file = temp_dir.path().join("diff.json");
        let schema_changes: SchemaChanges = {
            let file = OpenOptions::new()
                .read(true)
                .open(&output_file)
                .expect("Failed to open file");
            serde_json::from_reader(file).expect("Failed to parse JSON")
        };
        // Note: span differences have disappeared.
        assert_eq!(
            schema_changes.count_changes(),
            25,
            "Expected 25 total changes in {:?}",
            schema_changes
        );
        assert_eq!(schema_changes.count_registry_attribute_changes(), 5);
        assert_eq!(schema_changes.count_added_registry_attributes(), 1);
        assert_eq!(schema_changes.count_removed_registry_attributes(), 1);
        assert_eq!(schema_changes.count_obsoleted_registry_attributes(), 1);
        assert_eq!(schema_changes.count_uncategorized_registry_attributes(), 1);
        assert_eq!(schema_changes.count_renamed_registry_attributes(), 1);
        assert_eq!(schema_changes.count_metric_changes(), 5);
        assert_eq!(schema_changes.count_span_changes(), 5);
        assert_eq!(schema_changes.count_event_changes(), 5);
        assert_eq!(schema_changes.count_resource_changes(), 5);
    }
}
