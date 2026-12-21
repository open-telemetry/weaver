// SPDX-License-Identifier: Apache-2.0

//! Generate artifacts for a semantic convention registry.

use std::path::PathBuf;

use clap::{Args, ValueEnum};
use log::info;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use weaver_common::diagnostic::DiagnosticMessages;
use weaver_common::log_success;
use weaver_forge::config::{Params, WeaverConfig};
use weaver_forge::file_loader::{FileLoader, FileSystemFileLoader};
use weaver_forge::{OutputProcessor, OutputTarget};

use crate::registry::{load_config, Error, PolicyArgs, RegistryArgs};
use crate::weaver::{Resolved, WeaverEngine};
use crate::{DiagnosticArgs, ExitDirectives};
use weaver_common::vdir::{VirtualDirectory, VirtualDirectoryLoader, VirtualDirectoryPath};
use weaver_config::{WeaverCommand, WeaverConfig as ProjectWeaverConfig};
use weaver_macros::weaver_command;

/// Output format for emitting a resolved registry without templates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum GenerateFormat {
    /// Pretty-printed JSON.
    Json,
    /// YAML.
    Yaml,
    /// Compact JSON, one object per line.
    Jsonl,
}

impl GenerateFormat {
    /// Returns the builtin format name accepted by [`OutputProcessor::new`].
    fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Yaml => "yaml",
            Self::Jsonl => "jsonl",
        }
    }
}

/// Generate artifacts from a semantic convention registry using Jinja templates.
#[weaver_command(section = "generate")]
#[derive(Debug, Args, WeaverCommand)]
pub struct RegistryGenerateArgs {
    /// Target to generate the artifacts for.
    #[config_only(default = "")]
    pub target: Option<String>,

    /// Path to the directory where the generated artifacts will be saved.
    /// Default is the `output` directory.
    #[config_only(default = "output")]
    pub output: Option<PathBuf>,

    /// Path to the directory where the templates are located.
    /// Default is the `templates` directory.
    #[arg(short = 't', long)]
    #[config(default = "templates")]
    pub templates: Option<String>,

    /// List of `weaver.yaml` configuration files to use. When there is a conflict, the last one
    /// will override the previous ones for the keys that are defined in both.
    #[arg(short = 'c', long)]
    pub config: Option<Vec<PathBuf>>,

    /// Parameters key=value, defined in the command line, to pass to the templates.
    /// The value must be a valid YAML value.
    #[arg(short = 'D', long, value_parser = parse_key_val)]
    pub param: Option<Vec<(String, Value)>>,

    /// Parameters, defined in a YAML file, to pass to the templates.
    #[arg(long)]
    pub params: Option<PathBuf>,

    /// Output format for emitting the resolved registry without templates.
    /// Writes to stdout unless an output directory is passed as the single
    /// positional argument, which creates `<dir>/resolved_registry.<ext>`.
    #[arg(
        long,
        value_enum,
        conflicts_with_all = ["templates", "config", "param", "params"]
    )]
    #[config]
    pub format: Option<GenerateFormat>,

    /// Parameters to specify the semantic convention registry
    #[command(flatten)]
    #[shared(registry)]
    registry: RegistryArgs,

    /// Policy parameters
    #[command(flatten)]
    #[shared(policy)]
    policy: PolicyArgs,

    /// Enable the most recent validation rules for the semconv registry. It is recommended
    /// to enable this flag when checking a new registry.
    #[arg(long, default_value = "false")]
    pub future: bool,

    /// Parameters to specify the diagnostic format.
    #[command(flatten)]
    #[shared(diagnostic)]
    pub diagnostic: DiagnosticArgs,
}

/// Utility function to parse key-value pairs from the command line.
pub(crate) fn parse_key_val(s: &str) -> Result<(String, Value), Error> {
    let pos = s.find('=').ok_or_else(|| Error::InvalidParam {
        param: s.to_owned(),
        error: "A valid parameter definition is `--param <name>=<yaml-value>`".to_owned(),
    })?;
    let value = serde_saphyr::from_str(&s[pos + 1..]).map_err(|e| Error::InvalidParam {
        param: s.to_owned(),
        error: format!("A valid parameter definition is `--param <name>=<yaml-value>`. Error: {e}"),
    })?;
    Ok((s[..pos].to_string(), value))
}

/// Validate template-only conflicts and positional args when `--format` is set.
fn resolve_format_output_dir(args: &RegistryGenerateArgs) -> Result<Option<PathBuf>, Error> {
    let conflicts: Vec<&str> = [
        args.templates.as_ref().map(|_| "--templates"),
        args.config.as_ref().map(|_| "--config"),
        args.param.as_ref().map(|_| "--param"),
        args.params.as_ref().map(|_| "--params"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !conflicts.is_empty() {
        return Err(Error::Config {
            error: format!("`--format` cannot be used with {}", conflicts.join(", ")),
        });
    }

    match (&args.target, &args.output) {
        (Some(_), Some(_)) => Err(Error::Config {
            error: "`--format` accepts at most one positional argument (the output directory); got both a target and an output path".to_owned(),
        }),
        (Some(dir), None) => Ok(Some(PathBuf::from(dir))),
        (None, Some(dir)) => Ok(Some(dir.clone())),
        (None, None) => Ok(None),
    }
}

/// Generate artifacts from a semantic convention registry.
pub(crate) fn command(
    args: &RegistryGenerateArgs,
    cfg: Option<&ProjectWeaverConfig>,
    vdir_loader: &VirtualDirectoryLoader,
) -> Result<ExitDirectives, DiagnosticMessages> {
    let cmd_config = load_config(args, cfg)?;
    let format_output = cmd_config
        .config
        .format
        .map(|format| resolve_format_output_dir(args).map(|dir| (format, dir)))
        .transpose()?;

    info!(
        "Generating artifacts for the registry `{}`",
        cmd_config.registry.registry
    );

    let mut diag_msgs = DiagnosticMessages::empty();
    let weaver = WeaverEngine::new(
        &cmd_config.registry,
        &cmd_config.policy,
        &cmd_config.resolve,
        vdir_loader,
    );
    let config = cmd_config.config;
    let resolved = weaver.load_and_resolve_main(&mut diag_msgs)?;

    if let Some((format, output_dir)) = format_output {
        let target = OutputTarget::from_optional_dir(output_dir.as_ref());
        let mut output = OutputProcessor::new(
            format.as_str(),
            "resolved_registry",
            None,
            None,
            target,
            Params::default(),
        )?;
        resolved.check_after_resolution_policy(&mut diag_msgs)?;
        match &resolved {
            Resolved::V1(v) => output.generate(v.template_schema()),
            Resolved::V2(v) => output.generate(v.template_schema()),
        }
        .map_err(DiagnosticMessages::from)?;

        if !diag_msgs.is_empty() {
            return Err(diag_msgs);
        }

        return Ok(ExitDirectives {
            exit_code: 0,
            warnings: None,
        });
    }

    let params = generate_params(args)?;
    let templates: VirtualDirectoryPath = config
        .templates
        .parse::<VirtualDirectoryPath>()
        .map_err(|e| {
            DiagnosticMessages::from(Error::InvalidParams {
                params_file: PathBuf::from(&config.templates),
                error: e.to_string(),
            })
        })?;
    let target = config.target;
    let output_path = config.output;
    let templates_dir = vdir_loader
        .open(&templates)
        .map_err(|e| Error::InvalidParams {
            params_file: PathBuf::from(templates.to_string()),
            error: e.to_string(),
        })?;
    let loader = FileSystemFileLoader::try_new(resolve_templates_root(&templates_dir), &target)?;
    let mut config = if let Some(paths) = &args.config {
        WeaverConfig::try_from_config_files(paths)
    } else {
        WeaverConfig::try_from_path(loader.root())
    }?;
    crate::registry::apply_template_config(&mut config, cfg);
    let mut output = OutputProcessor::from_template_config(
        config,
        loader,
        params,
        OutputTarget::Directory(output_path),
    )?;
    resolved.check_after_resolution_policy(&mut diag_msgs)?;
    match resolved {
        // A v2 registry goes through `generate_v2_registry`, so a template can
        // look up the entities that `entity_associations` names.
        Resolved::V2(v) => {
            output.generate_v2_registry(v.into_template_schema())?;
        }
        Resolved::V1(v) => {
            output.generate(v.template_schema())?;
        }
    }

    if !diag_msgs.is_empty() {
        return Err(diag_msgs);
    }

    log_success("Artifacts generated successfully");
    Ok(ExitDirectives {
        exit_code: 0,
        warnings: None,
    })
}

/// Compute the effective templates root.
/// If a `registry` subdirectory exists under the provided templates directory,
/// that subdirectory is returned, otherwise the original directory path is returned.
pub(crate) fn resolve_templates_root(templates_dir: &VirtualDirectory) -> PathBuf {
    let base = templates_dir.path();
    let candidate = base.join("registry");
    if candidate.is_dir() {
        candidate
    } else {
        base.to_path_buf()
    }
}

/// Generate the parameters to pass to the templates.
/// The `--params` argument (if provided) is used to load the parameters from a YAML file.
/// Then the key-value pairs from the `--param` arguments are added to the parameters.
/// So `--param key=value` will override the value of `key` if it exists in the YAML file.
fn generate_params(args: &RegistryGenerateArgs) -> Result<Params, Error> {
    generate_params_shared(&args.param, &args.params)
}

pub(crate) fn generate_params_shared(
    direct: &Option<Vec<(String, Value)>>,
    file: &Option<PathBuf>,
) -> Result<Params, Error> {
    // Load the parameters from the YAML file or if not provided, use the default parameters.
    let mut params = if let Some(params_file) = file {
        let file = std::fs::File::open(params_file).map_err(|e| Error::InvalidParams {
            params_file: params_file.clone(),
            error: e.to_string(),
        })?;
        serde_saphyr::from_reader(file).map_err(|e| Error::InvalidParams {
            params_file: params_file.clone(),
            error: e.to_string(),
        })?
    } else {
        Params::default()
    };

    // Override the parameters with the key-value pairs from the command line.
    if let Some(param) = direct {
        for (name, value) in param {
            _ = params.params.insert(name.clone(), value.clone());
        }
    }
    Ok(params)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use tempfile::TempDir;
    use weaver_diff::diff_dir;

    use crate::cli::{Cli, Commands};
    use crate::registry::generate::RegistryGenerateArgs;
    use crate::registry::{PolicyArgs, RegistryArgs, RegistryCommand, RegistrySubCommand};
    use crate::run_command;
    use weaver_common::vdir::VirtualDirectoryPath;

    #[test]
    fn test_config_cli_consistency() {
        use crate::registry::tests::assert_config_cli_consistency;
        assert_config_cli_consistency::<RegistryGenerateArgs>();
    }

    #[test]
    fn test_registry_generate() {
        let temp_output = tempfile::Builder::new()
            .prefix("output")
            .tempdir()
            .expect("Failed to create temporary directory")
            .keep();
        let cli = Cli {
            debug: 0,
            quiet: false,
            future: false,
            allow_git_credentials: false,
            config: None,
            vdir_max_size: None,
            vdir_max_archive_files: None,
            command: Some(Commands::Registry(RegistryCommand {
                command: RegistrySubCommand::Generate(RegistryGenerateArgs {
                    target: Some("rust".to_owned()),
                    output: Some(temp_output.clone()),
                    templates: Some("crates/weaver_codegen_test/templates/".to_owned()),
                    config: None,
                    param: None,
                    params: None,
                    format: None,
                    registry: RegistryArgs {
                        registry: Some(VirtualDirectoryPath::LocalFolder {
                            path: "crates/weaver_codegen_test/semconv_registry/".to_owned(),
                        }),
                        ..Default::default()
                    },
                    policy: PolicyArgs {
                        skip_policies: Some(true),
                        ..Default::default()
                    },
                    future: false,
                    diagnostic: Default::default(),
                }),
            })),
        };

        let exit_directive = run_command(&cli);
        // The command should succeed.
        assert_eq!(exit_directive.exit_code, 0);

        // Hashset containing recursively all the relative paths of rust files in the
        // output directory.
        let rust_files: std::collections::HashSet<_> = walkdir::WalkDir::new(&temp_output)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "rs"))
            .map(|e| {
                e.path()
                    .strip_prefix(&temp_output)
                    .unwrap()
                    .to_string_lossy()
                    .to_string()
            })
            .collect();

        let expected_rust_files = vec![
            "attributes/client.rs",
            "metrics/system.rs",
            "attributes/mod.rs",
            "metrics/http.rs",
            "attributes/exception.rs",
            "attributes/server.rs",
            "metrics/mod.rs",
            "attributes/network.rs",
            "attributes/url.rs",
            "attributes/http.rs",
            "attributes/system.rs",
            "attributes/error.rs",
        ]
        .into_iter()
        .map(|s| {
            // Split the string by `/` and join the parts with the OS specific separator.
            s.split('/')
                .collect::<PathBuf>()
                .to_string_lossy()
                .to_string()
        })
        .collect::<std::collections::HashSet<_>>();

        assert_eq!(rust_files, expected_rust_files);

        // Now, let's run the command again with the policy checks enabled.
        let cli = Cli {
            debug: 0,
            quiet: false,
            future: false,
            allow_git_credentials: false,
            config: None,
            vdir_max_size: None,
            vdir_max_archive_files: None,
            command: Some(Commands::Registry(RegistryCommand {
                command: RegistrySubCommand::Generate(RegistryGenerateArgs {
                    target: Some("rust".to_owned()),
                    output: Some(temp_output.clone()),
                    templates: Some("crates/weaver_codegen_test/templates/".to_owned()),
                    config: None,
                    param: None,
                    params: None,
                    format: None,
                    registry: RegistryArgs {
                        registry: Some(VirtualDirectoryPath::LocalFolder {
                            path: "crates/weaver_codegen_test/semconv_registry/".to_owned(),
                        }),
                        ..Default::default()
                    },
                    policy: PolicyArgs {
                        ..Default::default()
                    },
                    future: false,
                    diagnostic: Default::default(),
                }),
            })),
        };

        let exit_directive = run_command(&cli);
        // The command should exit with an error code.
        assert_eq!(exit_directive.exit_code, 1);
    }

    #[test]
    fn test_registry_generate_with_config() {
        let temp_output = TempDir::new()
            .expect("Failed to create temporary directory")
            .keep();
        let cli = Cli {
            debug: 0,
            quiet: false,
            future: false,
            allow_git_credentials: false,
            config: None,
            vdir_max_size: None,
            vdir_max_archive_files: None,
            command: Some(Commands::Registry(RegistryCommand {
                command: RegistrySubCommand::Generate(RegistryGenerateArgs {
                    target: Some("rust".to_owned()),
                    output: Some(temp_output.clone()),
                    templates: Some("crates/weaver_codegen_test/templates/".to_owned()),
                    config: Some(vec![
                        PathBuf::from(
                            "crates/weaver_codegen_test/templates/registry/alt_weaver.yaml",
                        ),
                        PathBuf::from(
                            "crates/weaver_codegen_test/templates/registry/rust/weaver.yaml",
                        ),
                    ]),
                    param: None,
                    params: None,
                    format: None,
                    registry: RegistryArgs {
                        registry: Some(VirtualDirectoryPath::LocalFolder {
                            path: "crates/weaver_codegen_test/semconv_registry/".to_owned(),
                        }),
                        ..Default::default()
                    },
                    policy: PolicyArgs {
                        skip_policies: Some(true),
                        ..Default::default()
                    },
                    future: false,
                    diagnostic: Default::default(),
                }),
            })),
        };

        let exit_directive = run_command(&cli);
        // The command should succeed.
        assert_eq!(exit_directive.exit_code, 0);

        // Hashset containing recursively all the relative paths of rust files in the
        // output directory.
        let rust_files: std::collections::HashSet<_> = walkdir::WalkDir::new(&temp_output)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "rs"))
            .map(|e| {
                e.path()
                    .strip_prefix(&temp_output)
                    .unwrap()
                    .to_string_lossy()
                    .to_string()
            })
            .collect();

        let expected_rust_files = vec![
            "attributes/client.rs",
            "attributes/mod.rs",
            "attributes/exception.rs",
            "attributes/server.rs",
            "attributes/network.rs",
            "attributes/url.rs",
            "attributes/http.rs",
            "attributes/system.rs",
            "attributes/error.rs",
        ]
        .into_iter()
        .map(|s| {
            // Split the string by `/` and join the parts with the OS specific separator.
            s.split('/')
                .collect::<PathBuf>()
                .to_string_lossy()
                .to_string()
        })
        .collect::<std::collections::HashSet<_>>();

        assert_eq!(rust_files, expected_rust_files);
    }

    #[test]
    fn test_registry_generate_with_symbolic_link_cases() {
        env_logger::builder().is_test(true).init();
        let test_cases = vec![
            (
                true, // follow_symlinks
                vec![
                    // expected files when following symlinks
                    "attributes/client.rs",
                    "metrics/system.rs",
                    "attributes/mod.rs",
                    "metrics/http.rs",
                    "attributes/exception.rs",
                    "attributes/server.rs",
                    "metrics/mod.rs",
                    "attributes/network.rs",
                    "attributes/url.rs",
                    "attributes/http.rs",
                    "attributes/system.rs",
                    "attributes/error.rs",
                ],
            ),
            (
                false,  // don't follow_symlinks
                vec![], // expect no files when not following symlinks
            ),
        ];

        for (follow_symlinks, expected_files) in test_cases {
            let temp_output = TempDir::new()
                .expect("Failed to create temporary directory")
                .keep();

            let cli = Cli {
                debug: 1,
                quiet: false,
                future: false,
                allow_git_credentials: false,
                config: None,
                vdir_max_size: None,
                vdir_max_archive_files: None,
                command: Some(Commands::Registry(RegistryCommand {
                    command: RegistrySubCommand::Generate(RegistryGenerateArgs {
                        target: Some("rust".to_owned()),
                        output: Some(temp_output.clone()),
                        templates: Some("crates/weaver_codegen_test/templates/".to_owned()),
                        config: None,
                        param: None,
                        params: None,
                        format: None,
                        registry: RegistryArgs {
                            registry: Some(VirtualDirectoryPath::LocalFolder {
                                path: "data/symbolic_test/".to_owned(),
                            }),
                            follow_symlinks: Some(follow_symlinks),
                            ..Default::default()
                        },
                        policy: PolicyArgs {
                            skip_policies: Some(true),
                            ..Default::default()
                        },
                        future: false,
                        diagnostic: Default::default(),
                    }),
                })),
            };

            let exit_directive = run_command(&cli);
            // The command should succeed in both cases
            assert_eq!(exit_directive.exit_code, 0);

            // Get the actual generated files
            let rust_files: std::collections::HashSet<_> = walkdir::WalkDir::new(&temp_output)
                .into_iter()
                .filter_map(|e| e.ok())
                .filter(|e| e.path().extension().is_some_and(|ext| ext == "rs"))
                .map(|e| {
                    e.path()
                        .strip_prefix(&temp_output)
                        .unwrap()
                        .to_string_lossy()
                        .to_string()
                })
                .collect();

            // Convert expected files to paths with proper OS separators
            let expected_rust_files: std::collections::HashSet<_> = expected_files
                .into_iter()
                .map(|s| {
                    s.split('/')
                        .collect::<PathBuf>()
                        .to_string_lossy()
                        .to_string()
                })
                .collect();

            assert_eq!(
                rust_files, expected_rust_files,
                "File sets don't match for follow_symlinks = {follow_symlinks}"
            );
        }
    }

    #[test]
    fn test_registry_generate_v2() {
        let temp_output = Path::new("tests/v2_forge/observed_output");

        // Delete all the files in the observed_output/target directory
        // before generating the new files.
        std::fs::remove_dir_all(temp_output).unwrap_or_default();

        let cli = Cli {
            debug: 0,
            quiet: false,
            future: false,
            allow_git_credentials: false,
            config: None,
            vdir_max_size: None,
            vdir_max_archive_files: None,
            command: Some(Commands::Registry(RegistryCommand {
                command: RegistrySubCommand::Generate(RegistryGenerateArgs {
                    target: Some("markdown".to_owned()),
                    output: Some(temp_output.to_path_buf()),
                    templates: Some("tests/v2_forge/templates/".to_owned()),
                    config: None,
                    param: None,
                    params: None,
                    format: None,
                    registry: RegistryArgs {
                        registry: Some(VirtualDirectoryPath::LocalFolder {
                            path: "tests/v2_forge/model/".to_owned(),
                        }),
                        v2: Some(true),
                        ..Default::default()
                    },
                    policy: PolicyArgs {
                        skip_policies: Some(true),
                        ..Default::default()
                    },
                    future: false,
                    diagnostic: Default::default(),
                }),
            })),
        };

        let exit_directive = run_command(&cli);
        // The command should succeed.
        assert_eq!(exit_directive.exit_code, 0);

        // validate expected = observed.
        let expected_output = Path::new("tests/v2_forge/expected_output");
        assert!(diff_dir(expected_output, temp_output).unwrap());
    }

    #[test]
    fn test_format_rejects_invalid_values_and_cli_conflicts() {
        use clap::Parser;

        let invalid_invocations = [
            vec!["weaver", "registry", "generate", "--format", "mute"],
            vec!["weaver", "registry", "generate", "--format", "xml"],
            vec![
                "weaver",
                "registry",
                "generate",
                "--format",
                "json",
                "--templates",
                "templates",
            ],
            vec![
                "weaver",
                "registry",
                "generate",
                "--format",
                "json",
                "-t",
                "templates",
            ],
            vec![
                "weaver",
                "registry",
                "generate",
                "--format",
                "json",
                "--config",
                "weaver.yaml",
            ],
            vec![
                "weaver",
                "registry",
                "generate",
                "--format",
                "json",
                "-c",
                "weaver.yaml",
            ],
            vec![
                "weaver", "registry", "generate", "--format", "json", "-D", "foo=bar",
            ],
            vec![
                "weaver", "registry", "generate", "--format", "json", "--param", "foo=bar",
            ],
            vec![
                "weaver",
                "registry",
                "generate",
                "--format",
                "json",
                "--params",
                "params.yaml",
            ],
        ];

        for args in invalid_invocations {
            assert!(
                Cli::try_parse_from(&args).is_err(),
                "expected CLI parse error for {args:?}"
            );
        }
    }

    #[test]
    fn test_format_config_conflicts_and_both_positionals() {
        use super::{command, GenerateFormat};
        use weaver_common::vdir::VirtualDirectoryLoader;

        let temp_cfg = tempfile::NamedTempFile::new().expect("temp config file");
        std::fs::write(temp_cfg.path(), "[generate]\nformat = \"json\"\n")
            .expect("write temp config");
        let cfg = weaver_config::load(temp_cfg.path()).expect("load config");
        let loader = VirtualDirectoryLoader::new();

        let base_args = || RegistryGenerateArgs {
            target: None,
            output: None,
            templates: None,
            config: None,
            param: None,
            params: None,
            format: None,
            registry: RegistryArgs {
                registry: Some(VirtualDirectoryPath::LocalFolder {
                    path: "crates/weaver_codegen_test/semconv_registry/".to_owned(),
                }),
                ..Default::default()
            },
            policy: PolicyArgs {
                skip_policies: Some(true),
                ..Default::default()
            },
            future: false,
            diagnostic: Default::default(),
        };

        let cases: Vec<(&str, RegistryGenerateArgs)> = vec![
            (
                "--templates",
                RegistryGenerateArgs {
                    templates: Some("templates".to_owned()),
                    ..base_args()
                },
            ),
            (
                "--config",
                RegistryGenerateArgs {
                    config: Some(vec![PathBuf::from("weaver.yaml")]),
                    ..base_args()
                },
            ),
            (
                "--param",
                RegistryGenerateArgs {
                    param: Some(vec![("k".to_owned(), serde_json::json!("v"))]),
                    ..base_args()
                },
            ),
            (
                "--params",
                RegistryGenerateArgs {
                    params: Some(PathBuf::from("params.yaml")),
                    ..base_args()
                },
            ),
            (
                "positional argument",
                RegistryGenerateArgs {
                    target: Some("rust".to_owned()),
                    output: Some(PathBuf::from("out")),
                    format: Some(GenerateFormat::Json),
                    ..base_args()
                },
            ),
        ];

        for (expected_msg, args) in cases {
            let err = command(&args, Some(&cfg), &loader)
                .expect_err(&format!("expected error mentioning {expected_msg}"));
            let rendered = format!("{err:?}");
            assert!(
                rendered.contains(expected_msg),
                "expected `{expected_msg}` in error: {rendered}"
            );
        }
    }

    #[test]
    fn test_registry_generate_format_v1_and_v2_to_dir() {
        use super::GenerateFormat;

        let registries = [
            ("crates/weaver_codegen_test/semconv_registry/", false),
            ("tests/v2_forge/model/", true),
        ];
        let formats = [
            (GenerateFormat::Json, "resolved_registry.json"),
            (GenerateFormat::Yaml, "resolved_registry.yaml"),
            (GenerateFormat::Jsonl, "resolved_registry.jsonl"),
        ];

        for (registry_path, v2) in registries {
            for (format, file_name) in formats {
                let temp_output = TempDir::new().expect("Failed to create temporary directory");
                let out_path = temp_output.path().join("out");
                let cli = Cli {
                    debug: 0,
                    quiet: false,
                    future: false,
                    allow_git_credentials: false,
                    config: None,
                    vdir_max_size: None,
                    vdir_max_archive_files: None,
                    command: Some(Commands::Registry(RegistryCommand {
                        command: RegistrySubCommand::Generate(RegistryGenerateArgs {
                            // Single positional argument becomes the output directory with --format.
                            target: Some(out_path.to_string_lossy().into_owned()),
                            output: None,
                            templates: None,
                            config: None,
                            param: None,
                            params: None,
                            format: Some(format),
                            registry: RegistryArgs {
                                registry: Some(VirtualDirectoryPath::LocalFolder {
                                    path: registry_path.to_owned(),
                                }),
                                v2: v2.then_some(true),
                                ..Default::default()
                            },
                            policy: PolicyArgs {
                                skip_policies: Some(true),
                                ..Default::default()
                            },
                            future: false,
                            diagnostic: Default::default(),
                        }),
                    })),
                };

                let exit_directive = run_command(&cli);
                assert_eq!(
                    exit_directive.exit_code, 0,
                    "failed for {registry_path} (v2={v2}, format={format:?})"
                );

                let written = out_path.join(file_name);
                let content = std::fs::read_to_string(&written)
                    .unwrap_or_else(|e| panic!("failed to read {}: {e}", written.display()));
                match format {
                    GenerateFormat::Json => {
                        let _: serde_json::Value =
                            serde_json::from_str(&content).expect("valid JSON");
                    }
                    GenerateFormat::Yaml => {
                        let _: serde_json::Value =
                            serde_saphyr::from_str(&content).expect("valid YAML");
                    }
                    GenerateFormat::Jsonl => {
                        let lines: Vec<&str> = content.lines().collect();
                        assert_eq!(lines.len(), 1, "expected single JSONL line");
                        let _: serde_json::Value =
                            serde_json::from_str(lines[0]).expect("valid JSONL line");
                    }
                }
            }
        }
    }

    #[test]
    fn test_registry_generate_format_enforces_policies() {
        use super::GenerateFormat;

        let temp_output = TempDir::new().expect("Failed to create temporary directory");
        let cli = Cli {
            debug: 0,
            quiet: false,
            future: false,
            allow_git_credentials: false,
            config: None,
            vdir_max_size: None,
            vdir_max_archive_files: None,
            command: Some(Commands::Registry(RegistryCommand {
                command: RegistrySubCommand::Generate(RegistryGenerateArgs {
                    target: Some(temp_output.path().to_string_lossy().into_owned()),
                    output: None,
                    templates: None,
                    config: None,
                    param: None,
                    params: None,
                    format: Some(GenerateFormat::Json),
                    registry: RegistryArgs {
                        registry: Some(VirtualDirectoryPath::LocalFolder {
                            path: "crates/weaver_codegen_test/semconv_registry/".to_owned(),
                        }),
                        ..Default::default()
                    },
                    policy: PolicyArgs::default(),
                    future: false,
                    diagnostic: Default::default(),
                }),
            })),
        };

        let exit_directive = run_command(&cli);
        assert_eq!(exit_directive.exit_code, 1);
    }
}
