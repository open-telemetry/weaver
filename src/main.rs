//! Weaver CLI tool.

#![allow(clippy::print_stdout)]

use std::path::PathBuf;

use clap::CommandFactory;
use clap::{Args, Parser};
use clap_complete::{generate, Shell};
use log::info;
use std::io;
use std::io::Write;

use registry::resolve_weaver_config;
use weaver_common::diagnostic::{enable_future_mode, DiagnosticMessages};
use weaver_common::log_error;
use weaver_forge::config::Params;
use weaver_forge::{OutputProcessor, OutputTarget};

use crate::cli::{Cli, Commands};
use crate::diagnostic::DEFAULT_DIAGNOSTIC_TEMPLATES;

mod cli;
mod crypto;
mod diagnostic;
mod registry;
mod serve;
mod weaver;

/// Set of parameters used to specify the diagnostic format.
///
/// All fields are `Option` so we can distinguish "user set this on the CLI"
/// from "use the default". Resolution happens via [`DiagnosticArgs::to_effective`].
#[derive(Args, Debug, Clone, Default)]
pub(crate) struct DiagnosticArgs {
    /// Format used to render the diagnostic messages. Predefined formats are: ansi, json,
    /// gh_workflow_command. [default: ansi]
    #[arg(long)]
    pub(crate) diagnostic_format: Option<String>,

    /// Path to the directory where the diagnostic templates are located.
    /// [default: diagnostic_templates]
    #[arg(long)]
    pub(crate) diagnostic_template: Option<PathBuf>,

    /// Send the output to stdout instead of stderr. [default: false]
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    pub(crate) diagnostic_stdout: Option<bool>,
}

impl DiagnosticArgs {
    /// Field names to list in `excluded_args()` for any command that
    /// flattens `DiagnosticArgs`.
    pub(crate) const EXCLUDED_ARGS: &[&str] = &[
        "diagnostic_format",
        "diagnostic_template",
        "diagnostic_stdout",
    ];

    /// Apply CLI overrides (layer 3) onto an effective diagnostic config.
    pub(crate) fn apply_to(&self, effective: &mut weaver_config::EffectiveDiagnosticConfig) {
        if let Some(format) = &self.diagnostic_format {
            effective.diagnostic_format.clone_from(format);
        }
        if let Some(template) = &self.diagnostic_template {
            effective.diagnostic_template.clone_from(template);
        }
        if let Some(v) = self.diagnostic_stdout {
            effective.diagnostic_stdout = v;
        }
    }

    /// Build an effective diagnostic config: defaults → config → CLI.
    pub(crate) fn to_effective(
        &self,
        cfg: Option<&weaver_config::WeaverConfig>,
    ) -> weaver_config::EffectiveDiagnosticConfig {
        let mut effective = weaver_config::EffectiveDiagnosticConfig::default();
        if let Some(wc) = cfg {
            effective.layer_config(&wc.diagnostics);
        }
        self.apply_to(&mut effective);
        effective
    }
}

/// Result of a command execution.
#[derive(Debug)]
pub(crate) struct CmdResult {
    pub(crate) command_result: Result<ExitDirectives, DiagnosticMessages>,
    pub(crate) diagnostics: weaver_config::EffectiveDiagnosticConfig,
}

/// Exit directives.
#[derive(Debug, Clone)]
pub(crate) struct ExitDirectives {
    /// Exit code.
    exit_code: i32,
    /// Non-error diagnostic messages to log out.
    warnings: Option<DiagnosticMessages>,
}

impl CmdResult {
    /// Create a new command result.
    pub(crate) fn new(
        command_result: Result<ExitDirectives, DiagnosticMessages>,
        diagnostics: weaver_config::EffectiveDiagnosticConfig,
    ) -> Self {
        Self {
            command_result,
            diagnostics,
        }
    }
}

fn main() -> Result<(), String> {
    // Reusable crates deliberately leave Rustls's process-wide crypto provider
    // unspecified. The CLI owns that decision, so install the provider selected
    // by its crypto-* feature before any HTTP or Git client can initialize.
    crypto::install_crypto_provider()?;

    let cli = Cli::parse();

    let start = std::time::Instant::now();

    if !cli.quiet {
        // Initialize the logger
        let level = if cli.debug == 1 {
            log::LevelFilter::Debug
        } else if cli.debug >= 2 {
            log::LevelFilter::Trace
        } else {
            log::LevelFilter::Info
        };
        env_logger::builder()
            .filter(None, level)
            .format(|buf, record| writeln!(buf, "{}", record.args()))
            .init();

        log::debug!("Debug is set to {}", cli.debug);
    }

    // Force the `miette` context to 5 lines.
    miette::set_hook(Box::new(|_| {
        Box::new(
            miette::MietteHandlerOpts::new()
                .terminal_links(true)
                .context_lines(5)
                .build(),
        )
    }))
    .expect("Failed to set miette hook");

    let exit_directives = run_command(&cli);

    let elapsed = start.elapsed();
    info!("\nTotal execution time: {:?}s", elapsed.as_secs_f64());

    // Exit the process with the exit code provided by the `run_command` function.
    #[allow(clippy::exit)]
    std::process::exit(exit_directives.exit_code);
}

/// Run the command specified by the CLI arguments and return the exit directives.
fn run_command(cli: &Cli) -> ExitDirectives {
    if cli.future {
        enable_future_mode();
    }
    if cli.allow_git_credentials {
        weaver_common::vdir::enable_git_credentials();
    }
    // Load `.weaver.toml` (global `--config` overrides cwd discovery) and
    // build the HTTP auth resolver once for the whole invocation.
    let weaver_config = match resolve_weaver_config(cli.config.as_deref()) {
        Ok(wc) => wc,
        Err(diag) => {
            return process_diagnostics(CmdResult::new(
                Err(diag),
                DiagnosticArgs::default().to_effective(None),
            ));
        }
    };
    let cfg = weaver_config.as_ref();
    let vdir_loader = resolve_vdir_loader(cli, cfg);
    let jq_overrides = resolve_jq_overrides(cli, cfg);
    let cmd_result = match &cli.command {
        Some(Commands::Registry(params)) => {
            registry::semconv_registry_with_jq_overrides(params, cfg, &vdir_loader, jq_overrides)
        }
        Some(Commands::Diagnostic(params)) => diagnostic::diagnostic(params),
        Some(Commands::Serve(params)) => serve::command(params, cfg, &vdir_loader, jq_overrides),
        Some(Commands::Completion(completions)) => {
            if let Err(e) = generate_completion(&completions.shell, &completions.completion_file) {
                log_error(&e);
                return ExitDirectives {
                    exit_code: 1,
                    warnings: None,
                };
            }
            return ExitDirectives {
                exit_code: 0,
                warnings: None,
            };
        }
        Some(Commands::MarkdownHelp) => {
            // Generate: cargo run -- --quiet markdown-help > docs/usage.md
            clap_markdown::print_help_markdown::<Cli>();
            return ExitDirectives {
                exit_code: 0,
                warnings: None,
            };
        }
        None => {
            return ExitDirectives {
                exit_code: 0,
                warnings: None,
            }
        }
    };

    process_diagnostics(cmd_result)
}

fn print_diagnostics(
    diagnostics: &weaver_config::EffectiveDiagnosticConfig,
    diagnostic_messages: &DiagnosticMessages,
) -> Result<(), weaver_forge::error::Error> {
    let target = if diagnostics.diagnostic_stdout {
        OutputTarget::Stdout
    } else {
        OutputTarget::Stderr
    };
    let mut output = OutputProcessor::new(
        &diagnostics.diagnostic_format,
        "errors",
        Some(&DEFAULT_DIAGNOSTIC_TEMPLATES),
        Some(diagnostics.diagnostic_template.clone()),
        target,
        Params::default(),
    )?;
    output.generate(diagnostic_messages)
}

/// Render the diagnostic messages based on the diagnostic configuration and return the exit
/// directives based on the diagnostic messages and the CmdResult quiet mode.
fn process_diagnostics(cmd_result: CmdResult) -> ExitDirectives {
    let diagnostics = &cmd_result.diagnostics;
    let mut exit_directives = if let Ok(exit_directives) = &cmd_result.command_result {
        exit_directives.clone()
    } else {
        ExitDirectives {
            exit_code: 0,
            warnings: None,
        }
    };

    if let Err(diagnostic_messages) = cmd_result.command_result {
        match print_diagnostics(diagnostics, &diagnostic_messages) {
            Ok(_) => {}
            Err(e) => {
                log_error(format!(
                    "Failed to render the diagnostic messages. Error: {e}"
                ));
                exit_directives.exit_code = 1;
                return exit_directives;
            }
        }
        if diagnostic_messages.has_error() {
            exit_directives.exit_code = 1;
        }
    } else if let Some(ref warnings) = exit_directives.warnings {
        if !warnings.is_empty() {
            match print_diagnostics(diagnostics, warnings) {
                Ok(_) => {}
                Err(e) => {
                    log_error(format!(
                        "Failed to render the diagnostic messages. Error: {e}"
                    ));
                }
            }
        }
    }

    exit_directives
}

fn resolve_vdir_loader(
    cli: &Cli,
    cfg: Option<&weaver_config::WeaverConfig>,
) -> weaver_common::vdir::VirtualDirectoryLoader {
    weaver_common::vdir::VirtualDirectoryLoader::new()
        .with_auth(registry::auth_resolver_from_config(cfg))
        .with_limits(resolve_vdir_limits(cli, cfg))
}

fn resolve_vdir_limits(
    cli: &Cli,
    cfg: Option<&weaver_config::WeaverConfig>,
) -> weaver_common::vdir::VdirLimits {
    let mut limits = weaver_common::vdir::VdirLimits::default();
    if let Some(wc) = cfg {
        if let Some(max_size) = wc.vdir.max_size {
            limits.max_size_bytes = max_size.as_bytes();
        }
        if let Some(max_files) = wc.vdir.max_archive_files {
            limits.max_archive_files = max_files.as_count();
        }
    }
    if let Some(max_size) = cli.vdir_max_size {
        limits.max_size_bytes = max_size.as_bytes();
    }
    if let Some(max_files) = cli.vdir_max_archive_files {
        limits.max_archive_files = max_files.as_count();
    }
    limits
}

fn resolve_jq_overrides(
    cli: &Cli,
    cfg: Option<&weaver_config::WeaverConfig>,
) -> weaver_common::jq::JqOverrides {
    weaver_common::jq::JqOverrides {
        max_results: cli
            .template_jq_max_results
            .or_else(|| cfg.and_then(|wc| wc.template.jq_max_results)),
        max_output_bytes: cli
            .template_jq_max_output_bytes
            .or_else(|| cfg.and_then(|wc| wc.template.jq_max_output_bytes)),
        max_errors: cli
            .template_jq_max_errors
            .or_else(|| cfg.and_then(|wc| wc.template.jq_max_errors)),
    }
}

fn generate_completion(shell: &Shell, output_file: &Option<PathBuf>) -> Result<(), String> {
    let mut app = Cli::command();
    let bin_name = app.get_name().to_owned();

    if let Some(file_path) = output_file {
        let file = std::fs::File::create(file_path)
            .map_err(|e| format!("Failed to create file '{}': {}", file_path.display(), e))?;
        generate(*shell, &mut app, bin_name, &mut io::BufWriter::new(file));
    } else {
        // Default to writing to STDOUT
        generate(*shell, &mut app, bin_name, &mut io::stdout());
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use weaver_common::vdir::{DEFAULT_MAX_ARCHIVE_FILES, DEFAULT_MAX_VDIR_SIZE_BYTES};

    #[test]
    fn test_cli_parses_vdir_limits_and_layers_over_config() {
        let cli_default = Cli::try_parse_from(["weaver", "registry", "check"]).unwrap();
        assert_eq!(cli_default.vdir_max_size, None);
        assert_eq!(cli_default.vdir_max_archive_files, None);

        let limits = resolve_vdir_limits(&cli_default, None);
        assert_eq!(limits.max_size_bytes, Some(DEFAULT_MAX_VDIR_SIZE_BYTES));
        assert_eq!(limits.max_archive_files, Some(DEFAULT_MAX_ARCHIVE_FILES));

        let mut cfg = weaver_config::WeaverConfig::default();
        cfg.vdir.max_size = Some("1GiB".parse().unwrap());
        cfg.vdir.max_archive_files = Some("unlimited".parse().unwrap());
        let layered = resolve_vdir_limits(&cli_default, Some(&cfg));
        assert_eq!(layered.max_size_bytes, Some(1024 * 1024 * 1024));
        assert_eq!(layered.max_archive_files, None);

        let cli_override = Cli::try_parse_from([
            "weaver",
            "--vdir-max-size",
            "unlimited",
            "--vdir-max-archive-files",
            "123",
            "registry",
            "check",
        ])
        .unwrap();
        let overridden = resolve_vdir_limits(&cli_override, Some(&cfg));
        assert_eq!(overridden.max_size_bytes, None);
        assert_eq!(overridden.max_archive_files, Some(123));

        let loader = resolve_vdir_loader(&cli_override, Some(&cfg));
        assert_eq!(loader.limits(), overridden);
    }

    #[test]
    fn test_cli_parses_jq_limits_and_layers_over_config() {
        use weaver_common::jq::{
            JqLimits, DEFAULT_MAX_JQ_ERRORS, DEFAULT_MAX_JQ_OUTPUT_BYTES, DEFAULT_MAX_JQ_RESULTS,
        };

        let cli_default = Cli::try_parse_from(["weaver", "registry", "check"]).unwrap();
        assert_eq!(cli_default.template_jq_max_results, None);
        assert_eq!(cli_default.template_jq_max_output_bytes, None);
        assert_eq!(cli_default.template_jq_max_errors, None);

        let mut limits = JqLimits::default();
        limits.apply_overrides(resolve_jq_overrides(&cli_default, None));
        assert_eq!(limits.max_results, Some(DEFAULT_MAX_JQ_RESULTS));
        assert_eq!(limits.max_output_bytes, Some(DEFAULT_MAX_JQ_OUTPUT_BYTES));
        assert_eq!(limits.max_errors, Some(DEFAULT_MAX_JQ_ERRORS));

        let mut cfg = weaver_config::WeaverConfig::default();
        cfg.template.jq_max_results = Some("250000".parse().unwrap());
        cfg.template.jq_max_output_bytes = Some("256MiB".parse().unwrap());
        cfg.template.jq_max_errors = Some("unlimited".parse().unwrap());

        let mut layered = JqLimits::default();
        layered.apply_overrides(resolve_jq_overrides(&cli_default, Some(&cfg)));
        assert_eq!(layered.max_results, Some(250_000));
        assert_eq!(layered.max_output_bytes, Some(256 * 1024 * 1024));
        assert_eq!(layered.max_errors, None);

        let cli_override = Cli::try_parse_from([
            "weaver",
            "--template-jq-max-results",
            "unlimited",
            "--template-jq-max-output-bytes",
            "64MiB",
            "--template-jq-max-errors",
            "42",
            "registry",
            "check",
        ])
        .unwrap();
        let mut overridden = JqLimits::default();
        overridden.apply_overrides(resolve_jq_overrides(&cli_override, Some(&cfg)));
        assert_eq!(overridden.max_results, None);
        assert_eq!(overridden.max_output_bytes, Some(64 * 1024 * 1024));
        assert_eq!(overridden.max_errors, Some(42));
    }
}
