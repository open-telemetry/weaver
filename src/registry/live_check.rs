// SPDX-License-Identifier: Apache-2.0

//! Perform checks on sample telemetry by:
//! - Comparing it to a semantic convention registry.
//! - Running built-in and custom policies to provide advice on how to improve the telemetry.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use axum::http::Uri;

use clap::Args;
use include_dir::{include_dir, Dir};
use serde_json::Value;

use log::info;
use weaver_common::diagnostic::{DiagnosticMessage, DiagnosticMessages};
use weaver_common::vdir::{VirtualDirectoryLoader, VirtualDirectoryPath};
use weaver_common::{log_info, log_success, log_warn};
use weaver_config::{FailOnLevel, WeaverConfig};
use weaver_emit::DEFAULT_OTLP_ENDPOINT;
use weaver_forge::{OutputProcessor, OutputTarget};
use weaver_live_check::advice::{
    Advisor, DeprecatedAdvisor, EnumAdvisor, RegoAdvisor, StabilityAdvisor, TypeAdvisor,
};
use weaver_live_check::finding_modifier::FindingModifier;
use weaver_live_check::json_file_ingester::JsonFileIngester;
use weaver_live_check::json_stdin_ingester::JsonStdinIngester;
use weaver_live_check::live_checker::LiveChecker;
use weaver_live_check::text_file_ingester::TextFileIngester;
use weaver_live_check::text_stdin_ingester::TextStdinIngester;
use weaver_live_check::{
    CumulativeStatistics, DisabledStatistics, Error, Ingester, LiveCheckReport, LiveCheckRunner,
    LiveCheckStatistics, Sample, VersionedRegistry,
};
use weaver_macros::weaver_command;

use crate::registry::generate::{generate_params_shared, parse_key_val};
use crate::registry::{load_config, resolve_advice_policies, PolicyArgs, RegistryArgs};
use crate::weaver::WeaverEngine;
use crate::{DiagnosticArgs, ExitDirectives};
use weaver_config::WeaverCommand;

use super::otlp::admin::Report;
use super::otlp::otlp_ingester::OtlpIngester;
use super::otlp::ListenerHandle;

/// Embedded default live check templates
pub(crate) static DEFAULT_LIVE_CHECK_TEMPLATES: Dir<'_> =
    include_dir!("defaults/live_check_templates");

/// The input source
#[derive(Debug, Clone)]
enum InputSource {
    File(PathBuf),
    Stdin,
    Otlp,
}

impl From<String> for InputSource {
    fn from(s: String) -> Self {
        match s.to_lowercase().as_str() {
            "stdin" | "s" => InputSource::Stdin,
            "otlp" | "o" => InputSource::Otlp,
            _ => InputSource::File(PathBuf::from(s)),
        }
    }
}

/// The input format
#[derive(Debug, Clone)]
enum InputFormat {
    Text,
    Json,
}

impl From<String> for InputFormat {
    fn from(s: String) -> Self {
        match s.to_lowercase().as_str() {
            "json" | "js" => InputFormat::Json,
            _ => InputFormat::Text,
        }
    }
}

/// Validate live telemetry against a semantic convention registry.
#[weaver_command(
    section = "live-check",
    config_type = "::weaver_config::LiveCheckConfig",
    extra_config_only = "finding_filters,finding_level_overrides,matchers,coverage_include,coverage_exclude,otlp_max_message_size"
)]
#[derive(Debug, Args, WeaverCommand)]
pub struct RegistryLiveCheckArgs {
    /// Parameters to specify the semantic convention registry
    #[command(flatten)]
    #[shared(registry)]
    registry: RegistryArgs,

    /// Policy parameters
    #[command(flatten)]
    #[shared(policy)]
    policy: PolicyArgs,

    /// Parameters key=value, defined in the command line, to pass to the templates.
    /// The value must be a valid YAML value.
    #[arg(short = 'D', long, value_parser = parse_key_val)]
    pub param: Option<Vec<(String, Value)>>,

    /// Parameters, defined in a YAML file, to pass to the templates.
    #[arg(long)]
    pub params: Option<PathBuf>,

    /// Parameters to specify the diagnostic format.
    #[command(flatten)]
    #[shared(diagnostic)]
    pub diagnostic: DiagnosticArgs,

    /// Where to read the input telemetry from. {file path} | stdin | otlp
    #[arg(long)]
    #[config(default = "otlp")]
    input_source: Option<String>,

    /// The format of the input telemetry. text | json (not required for OTLP)
    #[arg(long)]
    #[config(default = "json")]
    input_format: Option<String>,

    /// Format used to render the report.
    /// Builtin formats: json, yaml, jsonl. Other values are template names (e.g. "ansi").
    #[arg(long)]
    #[config(default = "ansi")]
    format: Option<String>,

    /// Path to the directory where the templates are located.
    #[arg(long)]
    #[config(default = "live_check_templates")]
    templates: Option<PathBuf>,

    /// Disable stream mode (build report before rendering).
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    #[config(default = "false")]
    no_stream: Option<bool>,

    /// Disable statistics accumulation. Useful for long-running sessions.
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    #[config(default = "false")]
    no_stats: Option<bool>,

    /// Also search the base attribute definitions of the registry and its
    /// dependencies for an attribute that is not on the matched signal or its
    /// attribute groups.
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    #[config(default = "false")]
    search_all_attributes: Option<bool>,

    /// Findings at this level or higher cause a non-zero exit code.
    /// Levels (highest→lowest): violation, improvement, information.
    /// Use `none` to never fail.
    #[arg(long)]
    #[config(default = "violation")]
    fail_on: Option<FailOnLevel>,

    /// Fail when the registry coverage is below this fraction (0 to 1).
    /// The `coverage` section of the config file scopes what is counted.
    #[arg(long)]
    #[config(path = "coverage.fail_below", optional)]
    fail_on_coverage_below: Option<f32>,

    /// Path to save generated artifacts. Use "none" to suppress output,
    /// "http" to serve the report at GET /report on the admin port until POST /shutdown
    /// (the inactivity timeout is then ignored).
    #[arg(short, long)]
    #[config]
    output: Option<PathBuf>,

    /// Address used by the gRPC and HTTP OTLP listeners and the admin port.
    #[clap(long)]
    #[config(path = "otlp.grpc_address")]
    otlp_grpc_address: Option<String>,

    /// Port used by the gRPC OTLP listener. 0 picks a free port.
    #[clap(long)]
    #[config(path = "otlp.grpc_port")]
    otlp_grpc_port: Option<u16>,

    /// Port used by the HTTP OTLP listener (binary protobuf). 0 picks a free port.
    #[clap(long)]
    #[config(path = "otlp.http_port")]
    otlp_http_port: Option<u16>,

    /// Enable OTLP log emission for live check policy findings.
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    #[config(path = "emit.otlp_logs")]
    emit_otlp_logs: Option<bool>,

    /// OTLP endpoint for log emission. When not set here or in the config file,
    /// `OTEL_EXPORTER_OTLP_LOGS_ENDPOINT`, then `OTEL_EXPORTER_OTLP_ENDPOINT`,
    /// apply. The default is `http://localhost:4317`.
    #[arg(long)]
    #[config(path = "emit.otlp_logs_endpoint", optional)]
    otlp_logs_endpoint: Option<String>,

    /// Use stdout for OTLP log emission (debug mode).
    #[arg(long, num_args = 0..=1, default_missing_value = "true")]
    #[config(path = "emit.otlp_logs_stdout")]
    otlp_logs_stdout: Option<bool>,

    /// Port used by the HTTP admin port (endpoints: /health, /stop, /report, /shutdown).
    #[clap(long)]
    #[config(path = "otlp.admin_port")]
    admin_port: Option<u16>,

    /// Max inactivity time in seconds before stopping the listener.
    #[clap(long)]
    #[config(path = "otlp.inactivity_timeout")]
    inactivity_timeout: Option<u64>,

    /// Advice policies file, directory or virtual directory. Set this to override the default policies; `builtin://otel.rego` adds them back. Can be specified multiple times.
    #[arg(long)]
    #[config]
    advice_policies: Option<Vec<VirtualDirectoryPath>>,

    /// Virtual directory, file, or glob pattern pointing to additional JSON/YAML files to load into OPA rego data (other extensions are ignored). Files are nested in OPA data using their relative path inside the glob base directory (e.g. schemas/user.json is loaded at data.user).
    #[arg(long)]
    #[config]
    advice_data: Option<VirtualDirectoryPath>,

    /// Advice preprocessor. A jq script to preprocess the registry data before passing to rego.
    #[arg(long)]
    #[config]
    advice_preprocessor: Option<PathBuf>,
}

fn default_advisors() -> Vec<Box<dyn Advisor>> {
    vec![
        Box::new(DeprecatedAdvisor),
        Box::new(StabilityAdvisor),
        Box::new(TypeAdvisor),
        Box::new(EnumAdvisor),
    ]
}

/// Where the OTLP SDK sends finding logs: the configured endpoint, then
/// `OTEL_EXPORTER_OTLP_LOGS_ENDPOINT`, then `OTEL_EXPORTER_OTLP_ENDPOINT`, then
/// the default. This mirrors the SDK, which does not expose the value it picks.
fn logs_endpoint(configured: Option<&str>, env: impl Fn(&str) -> Option<String>) -> String {
    let from_env = |var: &str| env(var).filter(|value| !value.is_empty());
    configured
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| from_env("OTEL_EXPORTER_OTLP_LOGS_ENDPOINT"))
        .or_else(|| from_env("OTEL_EXPORTER_OTLP_ENDPOINT"))
        .unwrap_or_else(|| DEFAULT_OTLP_ENDPOINT.to_owned())
}

/// True when `endpoint` reaches the `listener` of this process: the same port
/// on a loopback or unspecified host, or on the listener's own address.
/// Host names other than `localhost` are not resolved. An endpoint that does
/// not parse is left to the exporter to report.
fn is_own_listener(endpoint: &str, listener: SocketAddr) -> bool {
    let Ok(uri) = endpoint.parse::<Uri>() else {
        return false;
    };
    let Some(host) = uri.host() else {
        return false;
    };
    // Without a scheme the SDK uses https.
    let default_port = if uri.scheme_str() == Some("http") {
        80
    } else {
        443
    };
    if uri.port_u16().unwrap_or(default_port) != listener.port() {
        return false;
    }
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified() || ip == listener.ip())
}

/// Generate output for a complete report - handles line-oriented special case
fn generate_report(
    output: &mut OutputProcessor,
    samples: Vec<Sample>,
    stats: LiveCheckStatistics,
) -> Result<(), weaver_forge::error::Error> {
    // Special handling: one line per sample, stats at end
    if output.is_line_oriented() {
        for sample in &samples {
            output.generate(sample)?;
        }
        match stats {
            LiveCheckStatistics::Cumulative(_) => output.generate(&stats),
            LiveCheckStatistics::Disabled(_) => Ok(()),
        }
    } else {
        let report = LiveCheckReport {
            samples,
            statistics: stats,
        };
        output.generate(&report)
    }
}

/// The most unseen names a coverage failure lists.
const MAX_UNSEEN_LISTED: usize = 20;

/// The first unseen names, and how many were left out.
fn unseen_summary(unseen: &[&str]) -> String {
    let listed = unseen
        .iter()
        .take(MAX_UNSEEN_LISTED)
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    match unseen.len().saturating_sub(MAX_UNSEEN_LISTED) {
        0 => listed,
        more => format!("{listed}, and {more} more"),
    }
}

/// Perform a live check on sample data by comparing it to a semantic convention registry.
pub(crate) fn command(
    args: &RegistryLiveCheckArgs,
    cfg: Option<&WeaverConfig>,
    vdir_loader: &VirtualDirectoryLoader,
) -> Result<ExitDirectives, DiagnosticMessages> {
    let mut exit_code = 0;

    let cmd_config = load_config(args, cfg)?;
    let config = cmd_config.config;
    let registry_args = cmd_config.registry;
    let policy_args = cmd_config.policy;

    if config.no_stats && config.coverage.fail_below.is_some() {
        return Err(DiagnosticMessages::from(crate::registry::Error::Config {
            error: "--fail-on-coverage-below needs statistics; remove --no-stats.".to_owned(),
        }));
    }

    let input_source = InputSource::from(config.input_source.clone());
    let input_format = InputFormat::from(config.input_format.clone());

    // Detect --output http mode
    let is_http_output = config
        .output
        .as_ref()
        .is_some_and(|p| p.to_str() == Some("http"));

    if is_http_output && !matches!(&input_source, InputSource::Otlp) {
        return Err(DiagnosticMessages::from(Error::OutputError {
            error: "--output http is only valid with --input otlp".to_owned(),
        }));
    }

    // For http output, create the processor in stdout mode (used for format/template config)
    let target = if is_http_output {
        OutputTarget::Stdout
    } else {
        OutputTarget::from_optional_dir(config.output.as_ref())
    };
    let mut output = OutputProcessor::new(
        &config.format,
        "live_check",
        Some(&DEFAULT_LIVE_CHECK_TEMPLATES),
        Some(config.templates.clone()),
        target,
        generate_params_shared(&args.param, &args.params)?,
    )?;

    info!("Weaver Registry Live Check");

    // Prepare the registry
    info!("Resolving registry `{}`", registry_args.registry);

    let mut diag_msgs = DiagnosticMessages::empty();
    let weaver = WeaverEngine::new(
        &registry_args,
        &policy_args,
        &cmd_config.resolve,
        vdir_loader,
    );
    let resolved_registry = weaver.load_and_resolve_main(&mut diag_msgs)?;
    let registry = match resolved_registry {
        crate::weaver::Resolved::V2(resolved_v2) => {
            resolved_v2.check_after_resolution_policy(&mut diag_msgs)?;
            VersionedRegistry::V2(Box::new(resolved_v2.into_template_schema()))
        }
        crate::weaver::Resolved::V1(resolved_v1) => {
            resolved_v1.check_after_resolution_policy(&mut diag_msgs)?;
            VersionedRegistry::V1(Box::new(resolved_v1.into_template_schema()))
        }
    };
    // Create the live checker with advisors
    let mut live_checker = LiveChecker::new(Arc::new(registry), default_advisors());

    live_checker.finding_modifier =
        FindingModifier::from_rules(&config.finding_filters, &config.finding_level_overrides)?;

    live_checker.set_matchers(&config.matchers)?;

    if config.search_all_attributes {
        live_checker.search_all_attributes()?;
    }

    live_checker.set_coverage(&config.coverage)?;

    let (advice_policies, _advice_policies_dirs) = resolve_advice_policies(
        config.advice_policies.as_deref().unwrap_or_default(),
        vdir_loader,
    )?;

    let advice_data_dir = vdir_loader
        .open_opt(config.advice_data.as_ref())
        .map_err(DiagnosticMessages::from_error)?;

    let data_pattern = advice_data_dir
        .as_ref()
        .map(|v| v.path_str().map(ToOwned::to_owned))
        .transpose()
        .map_err(DiagnosticMessages::from_error)?;

    let rego_advisor = RegoAdvisor::new(
        &live_checker,
        &advice_policies,
        &config.advice_preprocessor,
        &data_pattern,
    )?
    .with_policy_timeout(policy_args.timeout.as_duration());
    live_checker.add_advisor(Box::new(rego_advisor));

    // Prepare the ingester
    let mut listener: Option<ListenerHandle> = None;
    let ingester = match (&input_source, &input_format) {
        (InputSource::File(path), InputFormat::Text) => TextFileIngester::new(path).ingest()?,

        (InputSource::Stdin, InputFormat::Text) => TextStdinIngester::new().ingest()?,

        (InputSource::File(path), InputFormat::Json) => JsonFileIngester::new(path).ingest()?,

        (InputSource::Stdin, InputFormat::Json) => JsonStdinIngester::new().ingest()?,

        (InputSource::Otlp, _) => {
            // With --output http the client owns the run: it stops it with
            // POST /stop and ends the process with POST /shutdown. A quiet
            // period must not end the run first.
            let inactivity_timeout = if is_http_output {
                if config.otlp.inactivity_timeout != 0 {
                    log_warn(
                        "--inactivity-timeout is ignored with --output http; \
                         the run stops on POST /stop",
                    );
                }
                0
            } else {
                config.otlp.inactivity_timeout
            };
            let otlp = OtlpIngester {
                otlp_grpc_address: config.otlp.grpc_address.clone(),
                otlp_grpc_port: config.otlp.grpc_port,
                otlp_http_port: config.otlp.http_port,
                admin_port: config.otlp.admin_port,
                inactivity_timeout,
                max_message_size: config.otlp.max_message_size,
            };
            let (iter, handle) = otlp.ingest_otlp()?;
            listener = Some(handle);
            iter
        }
    };

    // Create Tokio runtime if OTLP log emission is enabled
    // Use a multi-threaded runtime so we can use spawn_blocking
    let rt = if config.emit.otlp_logs {
        Some(
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(|e| {
                    DiagnosticMessages::from(Error::OutputError {
                        error: format!("Failed to create Tokio runtime: {}", e),
                    })
                })?,
        )
    } else {
        None
    };

    // Enter the runtime context if OTLP emission is enabled
    // This is required for the batch exporter to spawn its background tasks
    let _guard = rt.as_ref().map(|rt| rt.enter());

    // Initialize OTLP emitter if requested
    // Must be done after entering the runtime
    if config.emit.otlp_logs {
        let emitter = if config.emit.otlp_logs_stdout {
            weaver_live_check::otlp_logger::OtlpEmitter::new_stdout()
        } else {
            let endpoint = logs_endpoint(config.emit.otlp_logs_endpoint.as_deref(), |var| {
                std::env::var(var).ok()
            });
            // Checked before any sample is read, so a loop can never start.
            let own_listener = listener.as_ref().and_then(|handle| {
                handle
                    .addrs()
                    .iter()
                    .find(|addr| is_own_listener(&endpoint, **addr))
            });
            if let Some(addr) = own_listener {
                return Err(crate::registry::Error::EmitLoop {
                    endpoint,
                    listener: addr.to_string(),
                }
                .into());
            }
            log_info(format!("Emitting findings as OTLP logs to {endpoint}"));
            weaver_live_check::otlp_logger::OtlpEmitter::new_grpc(&endpoint)?
        };
        live_checker.otlp_emitter = Some(std::rc::Rc::new(emitter));
    }

    let report_mode = if is_http_output || output.is_file_output() {
        // HTTP output and file output force report mode
        true
    } else {
        // This flag is not set by default. The user can set it to disable streaming output
        // and force report mode.
        config.no_stream
    };

    let mut stats = if config.no_stats {
        LiveCheckStatistics::Disabled(DisabledStatistics::default())
    } else {
        LiveCheckStatistics::Cumulative(CumulativeStatistics::new(&live_checker.registry))
    };

    let mut samples = Vec::new();
    for mut sample in ingester {
        sample.run_live_check(&mut live_checker, &mut stats, None, &sample.clone())?;
        if report_mode {
            samples.push(sample);
        } else {
            // Output this sample immediately (streaming mode)
            output.generate(&sample).map_err(DiagnosticMessages::from)?;
        }
    }

    stats.finalize(&live_checker);
    // A `None` threshold never fails.
    if let Some(threshold) = config.fail_on.as_finding_threshold() {
        if stats.should_fail(threshold) {
            exit_code = 1;
        }
    }

    if let (Some(threshold), Some(coverage)) =
        (config.coverage.fail_below, stats.registry_coverage())
    {
        if coverage < threshold {
            diag_msgs.extend_from_vec(vec![DiagnosticMessage::new(
                crate::registry::Error::CoverageBelowThreshold {
                    coverage,
                    threshold,
                    unseen: unseen_summary(&stats.unseen(live_checker.coverage_scope())),
                },
            )]);
        }
    }

    if is_http_output {
        let content_type = output.content_type().to_owned();
        let body = if output.is_line_oriented() {
            // For line-oriented formats (jsonl), build the body line by line
            let mut lines = Vec::new();
            for sample in &samples {
                lines.push(
                    output
                        .generate_to_string(sample)
                        .map_err(DiagnosticMessages::from)?,
                );
            }
            match &stats {
                LiveCheckStatistics::Cumulative(_) => {
                    lines.push(
                        output
                            .generate_to_string(&stats)
                            .map_err(DiagnosticMessages::from)?,
                    );
                }
                LiveCheckStatistics::Disabled(_) => {}
            }
            lines.join("\n")
        } else {
            let report = LiveCheckReport {
                samples,
                statistics: stats,
            };
            output
                .generate_to_string(&report)
                .map_err(DiagnosticMessages::from)?
        };
        // Serve the report at GET /report until POST /shutdown or a signal ends
        // the process. Reading it is the client's job.
        if let Some(handle) = listener.take() {
            handle.serve_report(Report {
                content_type,
                body: body.into(),
            });
        }
    } else if report_mode {
        generate_report(&mut output, samples, stats).map_err(DiagnosticMessages::from)?;
    } else {
        // Stats only (streaming mode finished)
        output.generate(&stats).map_err(DiagnosticMessages::from)?;
    }

    // The report is out. A waiting /stop returns and the listener ends.
    if let Some(handle) = listener {
        handle.finish();
    }

    for matcher in live_checker.matchers().iter() {
        if let Some((count, error)) = matcher.errors() {
            diag_msgs.extend_from_vec(vec![DiagnosticMessage::new(
                crate::registry::Error::MatcherFailedAtRuntime {
                    id: matcher.id.clone(),
                    count,
                    error: error.to_owned(),
                },
            )]);
        }
        if matcher.matched() == 0 {
            diag_msgs.extend_from_vec(vec![DiagnosticMessage::new(
                crate::registry::Error::MatcherNeverFired {
                    id: matcher.id.clone(),
                },
            )]);
        }
    }

    // Shutdown OTLP emitter to flush any pending log records
    if let Some(emitter) = live_checker.otlp_emitter {
        emitter.shutdown()?;
    }

    log_success(format!(
        "Performed live check for registry `{}`",
        registry_args.registry
    ));

    if diag_msgs.has_error() {
        return Err(diag_msgs);
    }

    Ok(ExitDirectives {
        exit_code,
        warnings: Some(diag_msgs),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use weaver_forge::config::Params;
    use weaver_forge::{OutputProcessor, OutputTarget};
    use weaver_live_check::{
        sample_attribute::SampleAttribute,
        sample_instrumentation_scope::SampleInstrumentationScope, LiveCheckResult, Sample,
    };

    use super::{
        is_own_listener, logs_endpoint, RegistryLiveCheckArgs, DEFAULT_LIVE_CHECK_TEMPLATES,
    };
    use crate::registry::tests::assert_config_cli_consistency;

    #[test]
    fn config_fields_match_cli_args() {
        assert_config_cli_consistency::<RegistryLiveCheckArgs>();
    }

    #[test]
    fn config_otlp_max_message_size_loads_from_weaver_toml() {
        use clap::Parser;
        use weaver_config::live_check::DEFAULT_MAX_OTLP_MESSAGE_BYTES;

        assert!(crate::Cli::try_parse_from([
            "weaver",
            "registry",
            "live-check",
            "--otlp-max-message-size",
            "16MiB",
        ])
        .is_err());

        let cli = crate::Cli::try_parse_from(["weaver", "registry", "live-check"])
            .expect("parse bare live-check");
        let Some(crate::Commands::Registry(reg)) = cli.command else {
            panic!("expected registry command");
        };
        let crate::registry::RegistrySubCommand::LiveCheck(args) = reg.command else {
            panic!("expected live-check args");
        };

        let default_cmd = crate::registry::load_config(&args, None).expect("load default config");
        assert_eq!(
            default_cmd.config.otlp.max_message_size.as_bytes(),
            Some(DEFAULT_MAX_OTLP_MESSAGE_BYTES)
        );

        let temp_cfg = tempfile::NamedTempFile::new().expect("temp config file");
        std::fs::write(
            temp_cfg.path(),
            "[live-check.otlp]\nmax_message_size = \"16MiB\"\n",
        )
        .expect("write custom config");
        let custom_wc = weaver_config::load(temp_cfg.path()).expect("load custom config");
        let custom_cmd =
            crate::registry::load_config(&args, Some(&custom_wc)).expect("load custom effective");
        assert_eq!(
            custom_cmd.config.otlp.max_message_size.as_bytes(),
            Some(16 * 1024 * 1024)
        );

        std::fs::write(
            temp_cfg.path(),
            "[live-check.otlp]\nmax_message_size = \"unlimited\"\n",
        )
        .expect("write unlimited config");
        let unlimited_wc = weaver_config::load(temp_cfg.path()).expect("load unlimited config");
        let unlimited_cmd = crate::registry::load_config(&args, Some(&unlimited_wc))
            .expect("load unlimited effective");
        assert_eq!(unlimited_cmd.config.otlp.max_message_size.as_bytes(), None);
    }

    #[test]
    fn ansi_output_displays_instrumentation_scope_through_the_normal_sample_path() {
        let output = OutputProcessor::new(
            "ansi",
            "live_check",
            Some(&DEFAULT_LIVE_CHECK_TEMPLATES),
            None,
            OutputTarget::Stdout,
            Params::default(),
        )
        .expect("ANSI output processor should load");

        let sample = Sample::InstrumentationScope(SampleInstrumentationScope {
            name: "scope-name".to_owned(),
            version: Some("1.2.3".to_owned()),
            schema_url: Some("https://example.test/schema".to_owned()),
            attributes: vec![SampleAttribute {
                name: "scope.environment".to_owned(),
                value: Some(json!("test")),
                r#type: None,
                live_check_result: Some(LiveCheckResult::new()),
            }],
            dropped_attributes_count: 2,
            live_check_result: Some(LiveCheckResult::new()),
        });

        let rendered = output
            .generate_to_string(&sample)
            .expect("ANSI sample should render");

        assert_eq!(
            rendered.matches("Instrumentation scope").count(),
            1,
            "{rendered}"
        );
        assert!(
            rendered.contains("\x1b[92mscope-name\x1b[0m"),
            "scope name should use the finding-level sample header colour: {rendered}"
        );
        assert!(rendered.contains("1.2.3"), "{rendered}");
        assert!(
            rendered.contains("https://example.test/schema"),
            "{rendered}"
        );
        assert!(rendered.contains("scope.environment"), "{rendered}");
    }

    fn env_of<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        |var| {
            vars.iter()
                .find(|(name, _)| *name == var)
                .map(|(_, value)| (*value).to_owned())
        }
    }

    #[test]
    fn the_logs_endpoint_follows_the_sdk_order() {
        let both = [
            ("OTEL_EXPORTER_OTLP_LOGS_ENDPOINT", "http://logs:4317"),
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://all:4317"),
        ];
        assert_eq!(
            logs_endpoint(Some("http://flag:4317"), env_of(&both)),
            "http://flag:4317"
        );
        assert_eq!(logs_endpoint(None, env_of(&both)), "http://logs:4317");
        assert_eq!(logs_endpoint(None, env_of(&both[1..])), "http://all:4317");
        let empty = [("OTEL_EXPORTER_OTLP_LOGS_ENDPOINT", "")];
        assert_eq!(
            logs_endpoint(Some(""), env_of(&empty)),
            "http://localhost:4317"
        );
    }

    #[test]
    fn an_endpoint_on_the_listener_port_of_this_host_is_a_loop() {
        let loopback = "127.0.0.1:4317".parse().expect("valid address");
        for endpoint in [
            "http://localhost:4317",
            "http://LOCALHOST:4317",
            "http://127.0.0.1:4317",
            "http://127.0.0.2:4317",
            "http://[::1]:4317",
            "http://0.0.0.0:4317",
            "localhost:4317",
        ] {
            assert!(is_own_listener(endpoint, loopback), "{endpoint}");
        }
        let lan = "192.168.1.10:4317".parse().expect("valid address");
        assert!(is_own_listener("http://192.168.1.10:4317", lan));
        let http_default = "127.0.0.1:80".parse().expect("valid address");
        assert!(is_own_listener("http://localhost", http_default));
    }

    #[test]
    fn an_endpoint_elsewhere_is_not_a_loop() {
        let loopback = "127.0.0.1:4317".parse().expect("valid address");
        for endpoint in [
            "http://localhost:4318",
            "http://collector:4317",
            "http://192.168.1.10:4317",
            "http://localhost",
            "not a uri",
        ] {
            assert!(!is_own_listener(endpoint, loopback), "{endpoint}");
        }
        // A listener on every address is only reached through this host.
        let any = "0.0.0.0:4317".parse().expect("valid address");
        assert!(is_own_listener("http://localhost:4317", any));
        assert!(!is_own_listener("http://collector:4317", any));
    }

    #[test]
    fn policy_timeout_reaches_live_check_rego_advisor() {
        use clap::Parser;

        let dir = tempfile::tempdir().expect("temp dir");
        let policy = dir.path().join("slow_advice.rego");
        std::fs::write(
            &policy,
            r#"
package live_check_advice
import rego.v1

deny contains finding if {
    heavy := [x | some i in numbers.range(1, 200); some j in numbers.range(1, 200); x := i + j]
    count(heavy) == 0
    finding := {"type": "advice", "advice_type": "slow", "advice_level": "violation", "message": "unreachable"}
}
"#,
        )
        .expect("write slow advice policy");

        let input = dir.path().join("samples.json");
        std::fs::write(
            &input,
            r#"[{"attribute": {"name": "test.attr", "value": "v"}}]"#,
        )
        .expect("write samples");

        let model = dir.path().join("model");
        std::fs::create_dir_all(&model).expect("create model dir");
        std::fs::write(
            model.join("registry.yaml"),
            r#"
groups:
  - id: registry.example
    type: attribute_group
    brief: Example attributes.
    attributes:
      - id: test.attr
        type: string
        brief: Example attribute.
        stability: stable
        examples: [v]
"#,
        )
        .expect("write registry");

        let cli_bounded = crate::cli::Cli::try_parse_from([
            "weaver",
            "registry",
            "live-check",
            "-r",
            model.to_str().unwrap(),
            "--skip-policies",
            "--advice-policies",
            policy.to_str().unwrap(),
            "--input-source",
            input.to_str().unwrap(),
            "--input-format",
            "json",
            "--output",
            "none",
            "--policy-timeout",
            "1ns",
        ])
        .expect("parse bounded live-check");
        assert_eq!(crate::run_command(&cli_bounded).exit_code, 1);

        let cli_unlimited = crate::cli::Cli::try_parse_from([
            "weaver",
            "registry",
            "live-check",
            "-r",
            model.to_str().unwrap(),
            "--skip-policies",
            "--advice-policies",
            policy.to_str().unwrap(),
            "--input-source",
            input.to_str().unwrap(),
            "--input-format",
            "json",
            "--output",
            "none",
            "--policy-timeout",
            "unlimited",
        ])
        .expect("parse unlimited live-check");
        assert_eq!(crate::run_command(&cli_unlimited).exit_code, 0);
    }
}
