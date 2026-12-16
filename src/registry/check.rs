// SPDX-License-Identifier: Apache-2.0

//! Check a semantic convention registry.

use crate::registry::{cue_input, load_config, Error, PolicyArgs, RegistryArgs};
use crate::weaver::WeaverEngine;
use crate::{DiagnosticArgs, ExitDirectives};
use clap::Args;
use log::info;
use std::path::PathBuf;
use weaver_common::diagnostic::DiagnosticMessages;
use weaver_common::vdir::{VirtualDirectoryLoader, VirtualDirectoryPath};
use weaver_config::{WeaverCommand, WeaverConfig};
use weaver_macros::weaver_command;
use weaver_semconv::registry_repo::RegistryRepo;

/// Validate a semantic convention registry against policies and schema rules.
#[weaver_command(section = "check")]
#[derive(Debug, Args, WeaverCommand)]
pub struct RegistryCheckArgs {
    /// Parameters to specify the semantic convention registry
    #[command(flatten)]
    #[shared(registry)]
    registry: RegistryArgs,

    /// Parameters to specify the baseline semantic convention registry
    #[arg(long)]
    baseline_registry: Option<VirtualDirectoryPath>,

    /// Local CUE 0.18.0 registry file. Repeat this option for more files.
    #[arg(long, conflicts_with_all = ["registry", "baseline_registry"])]
    cue_file: Vec<PathBuf>,

    /// Policy parameters
    #[command(flatten)]
    #[shared(policy)]
    policy: PolicyArgs,

    /// Parameters to specify the diagnostic format.
    #[command(flatten)]
    #[shared(diagnostic)]
    pub diagnostic: DiagnosticArgs,
}

/// Check a semantic convention registry.
pub(crate) fn command(
    args: &RegistryCheckArgs,
    cfg: Option<&WeaverConfig>,
    vdir_loader: &VirtualDirectoryLoader,
) -> Result<ExitDirectives, DiagnosticMessages> {
    let mut cmd_config = load_config(args, cfg)?;
    let _cue_registry = if args.cue_file.is_empty() {
        None
    } else {
        cue_input::guard(
            cmd_config.registry.v2,
            cmd_config.policy.skip_policies,
            args.registry.registry.is_some()
                || cfg.is_some_and(|config| config.registry.path.is_some()),
        )?;
        let registry = cue_input::materialize(&args.cue_file)?;
        let path = registry.path().to_str().ok_or_else(|| Error::Config {
            error: "CUE registry temporary path is not valid UTF-8".into(),
        })?;
        cmd_config.registry.registry = VirtualDirectoryPath::LocalFolder {
            path: path.to_owned(),
        };
        Some(registry)
    };
    let mut diag_msgs = DiagnosticMessages::empty();
    info!("Weaver Registry Check");
    info!("Checking registry `{}`", cmd_config.registry.registry);
    let weaver = WeaverEngine::new(
        &cmd_config.registry,
        &cmd_config.policy,
        &cmd_config.resolve,
        vdir_loader,
    );

    // Initialize the main registry.
    let main_resolved = weaver.load_and_resolve_main(&mut diag_msgs)?;

    // Initialize the baseline registry if provided.
    let baseline = if let Some(br) = args.baseline_registry.as_ref() {
        // ignore non-fatal loading warnings for baseline.
        let mut ignored = DiagnosticMessages::empty();
        let registry_repo = RegistryRepo::try_new_with_loader_and_limit(
            None,
            br,
            &mut vec![],
            vdir_loader,
            cmd_config.registry.max_yaml_file_size.as_bytes(),
        )?;
        Some(weaver.load_and_resolve_repo(registry_repo, &mut ignored)?)
    } else {
        None
    };

    main_resolved.check_after_resolution_policy(&mut diag_msgs)?;
    // Now the comparison.
    if let Some(b) = baseline {
        main_resolved.check_comparison_after_resolution(&b, &mut diag_msgs)?;
    }

    if !diag_msgs.is_empty() {
        return Err(diag_msgs);
    }

    Ok(ExitDirectives {
        exit_code: 0,
        warnings: None,
    })
}

#[cfg(test)]
mod tests {
    use crate::cli::{Cli, Commands};
    use crate::registry::check::RegistryCheckArgs;
    use crate::registry::{
        semconv_registry, PolicyArgs, RegistryArgs, RegistryCommand, RegistrySubCommand,
    };
    use crate::run_command;
    use weaver_common::vdir::{VirtualDirectoryLoader, VirtualDirectoryPath};

    #[test]
    fn test_config_cli_consistency() {
        use crate::registry::tests::assert_config_cli_consistency;
        assert_config_cli_consistency::<RegistryCheckArgs>();
    }

    #[test]
    fn test_policy_finding_filter_config_reaches_engine() {
        use clap::Parser;
        let dir = tempfile::tempdir().unwrap();
        let policy = dir.path().join("test.rego");
        std::fs::write(
            &policy,
            r#"
            package after_resolution
            import rego.v1
            deny contains {"id": "test_removed", "message": "removed", "level": "violation", "signal_type": "entity", "signal_name": "device"}
        "#,
        )
        .unwrap();
        let config = dir.path().join(".weaver.toml");
        std::fs::write(
            &config,
            r#"
            [[policy.finding_filters]]
            exclude = ["test_removed"]
            signal_type = "entity"
            signal_names = ["dev*"]
        "#,
        )
        .unwrap();
        let model = dir.path().join("model");
        std::fs::create_dir_all(&model).unwrap();
        std::fs::write(
            model.join("registry.yaml"),
            r#"
            groups:
              - id: registry.example
                type: attribute_group
                brief: Example attributes.
                attributes:
                  - id: example.name
                    type: string
                    brief: Example name.
                    stability: development
                    examples: [example]
        "#,
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "weaver",
            "--config",
            config.to_str().unwrap(),
            "registry",
            "check",
            "-r",
            model.to_str().unwrap(),
            "-p",
            policy.to_str().unwrap(),
        ])
        .unwrap();
        assert_eq!(run_command(&cli).exit_code, 0);
        std::fs::write(
            &config,
            r#"
            [[policy.finding_filters]]
            exclude = ["test_removed"]
            signal_names = ["host"]
        "#,
        )
        .unwrap();
        assert_eq!(run_command(&cli).exit_code, 1);
    }

    #[test]
    fn test_registry_check_exit_code() {
        let cli = Cli {
            debug: 0,
            quiet: false,
            future: false,
            allow_git_credentials: false,
            config: None,
            vdir_max_size: None,
            vdir_max_archive_files: None,
            command: Some(Commands::Registry(RegistryCommand {
                command: RegistrySubCommand::Check(RegistryCheckArgs {
                    registry: RegistryArgs {
                        registry: Some(VirtualDirectoryPath::LocalFolder {
                            path: "crates/weaver_codegen_test/semconv_registry/".to_owned(),
                        }),
                        ..Default::default()
                    },
                    baseline_registry: None,
                    cue_file: Vec::new(),
                    policy: PolicyArgs {
                        skip_policies: Some(true),
                        ..Default::default()
                    },
                    diagnostic: Default::default(),
                }),
            })),
        };

        let exit_directive = run_command(&cli);
        // The command should succeed.
        assert_eq!(exit_directive.exit_code, 0);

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
                command: RegistrySubCommand::Check(RegistryCheckArgs {
                    registry: RegistryArgs {
                        registry: Some(VirtualDirectoryPath::LocalFolder {
                            path: "crates/weaver_codegen_test/semconv_registry/".to_owned(),
                        }),
                        ..Default::default()
                    },
                    baseline_registry: None,
                    cue_file: Vec::new(),
                    policy: PolicyArgs {
                        ..Default::default()
                    },
                    diagnostic: Default::default(),
                }),
            })),
        };

        let exit_directive = run_command(&cli);
        // The command should exit with an error code.
        assert_eq!(exit_directive.exit_code, 1);
    }

    #[test]
    fn test_semconv_registry() {
        let registry_cmd = RegistryCommand {
            command: RegistrySubCommand::Check(RegistryCheckArgs {
                registry: RegistryArgs {
                    registry: Some(VirtualDirectoryPath::LocalFolder {
                        path: "crates/weaver_codegen_test/semconv_registry/".to_owned(),
                    }),
                    ..Default::default()
                },
                baseline_registry: None,
                cue_file: Vec::new(),
                policy: PolicyArgs {
                    ..Default::default()
                },
                diagnostic: Default::default(),
            }),
        };

        let cmd_result = semconv_registry(&registry_cmd, None, &VirtualDirectoryLoader::new());
        // Violations should be observed.
        assert!(cmd_result.command_result.is_err());
        if let Err(diag_msgs) = cmd_result.command_result {
            assert!(!diag_msgs.is_empty());
            assert_eq!(
                diag_msgs.len(),
                2 /* legacy template examples format */
                + 3 /* missing stability on enum members */
                + 13 /* before resolution */
                + 3 /* metric after resolution */
                + 9 /* http after resolution */
                + 1 /* deprecated string note */
            );
        }
    }

    #[test]
    fn test_v2_policies() {
        let registry_cmd = RegistryCommand {
            command: RegistrySubCommand::Check(RegistryCheckArgs {
                registry: RegistryArgs {
                    registry: Some(VirtualDirectoryPath::LocalFolder {
                        path: "tests/v2_check/".to_owned(),
                    }),
                    v2: Some(true),
                    ..Default::default()
                },
                baseline_registry: None,
                cue_file: Vec::new(),
                policy: PolicyArgs {
                    display_policy_coverage: Some(true),
                    ..Default::default()
                },
                diagnostic: Default::default(),
            }),
        };
        let cmd_result = semconv_registry(&registry_cmd, None, &VirtualDirectoryLoader::new());
        // V2 Violations should be observed.
        assert!(cmd_result.command_result.is_err());
        if let Err(diag_msgs) = cmd_result.command_result {
            assert!(!diag_msgs.is_empty());
            assert!(diag_msgs
                .clone()
                .into_inner()
                .iter()
                .any(|msg| format!("{msg:?}").contains("invalid_metric_attr")));
            assert_eq!(
                diag_msgs.len(),
                1 /* Unstable file version */
                + 1 /* post-resolution metric error */
            );
        }
    }

    /// A policy reads an entity definition through the `semconv` rego library:
    /// `entity_refs` walks the association tree, and `lookup_entity` follows the
    /// leaf into the dependency that defines the entity.
    #[test]
    fn test_v2_entity_association_policies() {
        let registry_cmd = RegistryCommand {
            command: RegistrySubCommand::Check(RegistryCheckArgs {
                registry: RegistryArgs {
                    registry: Some(VirtualDirectoryPath::LocalFolder {
                        path: "tests/v2_check_entities/main".to_owned(),
                    }),
                    v2: Some(true),
                    ..Default::default()
                },
                baseline_registry: None,
                cue_file: Vec::new(),
                policy: PolicyArgs {
                    ..Default::default()
                },
                diagnostic: Default::default(),
            }),
        };
        let cmd_result = semconv_registry(&registry_cmd, None, &VirtualDirectoryLoader::new());
        assert!(cmd_result.command_result.is_err());
        if let Err(diag_msgs) = cmd_result.command_result {
            // The metric names two entities of the dependency. Only `host` is
            // unstable, so the stable one raises nothing.
            let messages = format!("{diag_msgs:?}");
            assert!(
                messages.contains("unstable_entity_association"),
                "expected the entity finding, got: {messages}"
            );
            assert!(
                messages.contains("entity 'host', which is 'development'"),
                "expected the finding to name the entity, got: {messages}"
            );
            assert_eq!(
                diag_msgs.len(),
                2 /* Unstable file version, one per registry */
                + 1 /* the unstable entity association */
            );
        }
    }

    #[test]
    fn test_v2_baseline_policies() {
        let registry_cmd = RegistryCommand {
            command: RegistrySubCommand::Check(RegistryCheckArgs {
                registry: RegistryArgs {
                    registry: Some(VirtualDirectoryPath::LocalFolder {
                        path: "tests/v2_check_baseline/next/".to_owned(),
                    }),
                    v2: Some(true),
                    ..Default::default()
                },
                baseline_registry: Some(VirtualDirectoryPath::LocalFolder {
                    path: "tests/v2_check_baseline/base".to_owned(),
                }),
                cue_file: Vec::new(),
                policy: PolicyArgs {
                    ..Default::default()
                },
                diagnostic: Default::default(),
            }),
        };
        let cmd_result = semconv_registry(&registry_cmd, None, &VirtualDirectoryLoader::new());
        // V2 Violations should be observed.
        assert!(cmd_result.command_result.is_err());
        if let Err(diag_msgs) = cmd_result.command_result {
            assert!(!diag_msgs.is_empty());
            assert!(diag_msgs
                .clone()
                .into_inner()
                .iter()
                .any(|msg| format!("{msg:?}")
                    .contains("cannot change required/recommended attributes")));
            assert_eq!(
                diag_msgs.len(),
                1 /* Unstable file version */
                + 1 /* baseline error checking */
            );
        }
    }

    #[test]
    fn test_v2_before_resolution_policies() {
        let registry_cmd = RegistryCommand {
            command: RegistrySubCommand::Check(RegistryCheckArgs {
                registry: RegistryArgs {
                    registry: Some(VirtualDirectoryPath::LocalFolder {
                        path: "tests/v2_check_before_resolution/".to_owned(),
                    }),
                    v2: Some(true),
                    ..Default::default()
                },
                baseline_registry: None,
                cue_file: Vec::new(),
                policy: PolicyArgs {
                    ..Default::default()
                },
                diagnostic: Default::default(),
            }),
        };
        let cmd_result = semconv_registry(&registry_cmd, None, &VirtualDirectoryLoader::new());
        // V2 should warn about before_resolution.
        assert!(cmd_result.command_result.is_err());
        if let Err(diag_msgs) = cmd_result.command_result {
            assert!(!diag_msgs.is_empty());
            assert!(diag_msgs
                .clone()
                .into_inner()
                .iter()
                .any(|msg| format!("{msg:?}").contains("is unsupported with V2")));
            assert_eq!(
                diag_msgs.len(),
                1 /* Unstable file version */
                + 1 /* before_resolution warning */
            );
        }
    }

    #[test]
    fn test_v2_entity_refinement_without_identity() {
        let registry_cmd = RegistryCommand {
            command: RegistrySubCommand::Check(RegistryCheckArgs {
                registry: RegistryArgs {
                    registry: Some(VirtualDirectoryPath::LocalFolder {
                        path: "crates/weaver_resolver/data/registry-test-v2-9-identity-refinement-no-identity/registry".to_owned(),
                    }),
                    v2: Some(true),
                    ..Default::default()
                },
                baseline_registry: None,
                cue_file: Vec::new(),
                policy: PolicyArgs {
                    ..Default::default()
                },
                diagnostic: Default::default(),
            }),
        };
        let cmd_result = semconv_registry(&registry_cmd, None, &VirtualDirectoryLoader::new());
        assert!(cmd_result.command_result.is_err());
        if let Err(diag_msgs) = cmd_result.command_result {
            let messages = format!("{diag_msgs:?}");
            assert!(
                messages.contains("Entity refinement `tiny.legacy.refined` cannot refine `entity.tiny.legacy`: `entity.tiny.legacy` does not declare any `identity` attributes and is not valid under the v2 schema"),
                "expected refinement without identity error, got: {messages}"
            );
        }
    }
}
