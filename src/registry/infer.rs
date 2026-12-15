// SPDX-License-Identifier: Apache-2.0

//! Generates a semantic convention registry file by inferring the schema from OTLP messages.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use clap::Args;
use log::info;
use weaver_infer::AccumulatedSamples;
use weaver_live_check::sample_resource::SampleResource;
use weaver_live_check::sample_span::{SampleSpan, SampleSpanEvent};
use weaver_live_check::Sample;
use weaver_semconv::semconv::Versioned;

use super::otlp::conversion::{
    otlp_log_record_to_sample_log, otlp_metric_to_sample, otlp_profile_to_sample,
    sample_attribute_from_key_value, span_kind_from_otlp_kind, status_from_otlp_status,
};
use super::otlp::grpc_stubs::proto::resource::v1::Resource;
use super::otlp::{listen_otlp_requests, ListenerPorts, OtlpRequest};
use crate::registry::load_config;
use crate::{DiagnosticArgs, ExitDirectives};
use weaver_common::diagnostic::DiagnosticMessages;
use weaver_common::log_success;
use weaver_common::vdir::VirtualDirectoryLoader;
use weaver_config::{WeaverCommand, WeaverConfig};
use weaver_macros::weaver_command;

/// Infer a semantic convention registry by observing live OTLP telemetry.
#[weaver_command(
    section = "infer",
    config_type = "::weaver_config::InferConfig",
    extra_config_only = "otlp_max_message_size",
    no_policy
)]
#[derive(Debug, Args, WeaverCommand)]
pub struct RegistryInferArgs {
    /// Parameters to specify the diagnostic format.
    #[command(flatten)]
    #[shared(diagnostic)]
    pub diagnostic: DiagnosticArgs,

    /// Output folder for generated YAML files.
    #[arg(short, long)]
    #[config(default = "./inferred-registry/")]
    output: Option<PathBuf>,

    /// Address used by the gRPC and HTTP OTLP listeners and the admin port. [default: 127.0.0.1]
    #[arg(long)]
    #[config(path = "otlp.grpc_address")]
    otlp_grpc_address: Option<String>,

    /// Port used by the gRPC OTLP listener. [default: 4317]
    #[arg(long)]
    #[config(path = "otlp.grpc_port")]
    otlp_grpc_port: Option<u16>,

    /// Port used by the HTTP OTLP listener (binary protobuf). [default: 4318]
    #[arg(long)]
    #[config(path = "otlp.http_port")]
    otlp_http_port: Option<u16>,

    /// Port used by the HTTP admin server (endpoints: /stop). [default: 8080]
    #[arg(long)]
    #[config(path = "otlp.admin_port")]
    admin_port: Option<u16>,

    /// Seconds of inactivity before auto-stop (0 = never). [default: 60]
    #[arg(long)]
    #[config(path = "otlp.inactivity_timeout")]
    inactivity_timeout: Option<u64>,
}

/// Accumulates resource attributes from an OTLP Resource into the accumulator.
fn accumulate_resource(resource: Option<Resource>, accumulator: &mut AccumulatedSamples) {
    if let Some(resource) = resource {
        let mut sample_resource = SampleResource {
            attributes: Vec::new(),
            live_check_result: None,
        };
        for attribute in resource.attributes {
            sample_resource
                .attributes
                .push(sample_attribute_from_key_value(&attribute));
        }
        accumulator.add_sample(Sample::Resource(sample_resource));
    }
}

fn process_otlp_request(request: OtlpRequest, accumulator: &mut AccumulatedSamples) -> bool {
    match request {
        OtlpRequest::Logs(logs) => {
            for resource_log in logs.resource_logs {
                accumulate_resource(resource_log.resource, accumulator);

                for scope_log in resource_log.scope_logs {
                    for log_record in scope_log.log_records {
                        let sample_log = otlp_log_record_to_sample_log(&log_record);
                        accumulator.add_sample(Sample::Log(sample_log));
                    }
                }
            }
            true
        }
        OtlpRequest::Metrics(metrics) => {
            for resource_metric in metrics.resource_metrics {
                accumulate_resource(resource_metric.resource, accumulator);

                for scope_metric in resource_metric.scope_metrics {
                    for metric in scope_metric.metrics {
                        let sample_metric = otlp_metric_to_sample(metric);
                        accumulator.add_sample(Sample::Metric(sample_metric));
                    }
                }
            }
            true
        }
        OtlpRequest::Traces(trace) => {
            for resource_span in trace.resource_spans {
                accumulate_resource(resource_span.resource, accumulator);

                for scope_span in resource_span.scope_spans {
                    for span in scope_span.spans {
                        let span_kind = span.kind();
                        let mut sample_span = SampleSpan {
                            name: span.name,
                            kind: span_kind_from_otlp_kind(span_kind),
                            r#type: None,
                            status: status_from_otlp_status(span.status),
                            attributes: Vec::new(),
                            span_events: Vec::new(),
                            span_links: Vec::new(),
                            instrumentation_scope: None,
                            live_check_result: None,
                            resource: None,
                            trace_id: None,
                            span_id: None,
                            parent_span_id: None,
                            trace_state: None,
                            start_time: None,
                            end_time: None,
                        };
                        for attribute in span.attributes {
                            sample_span
                                .attributes
                                .push(sample_attribute_from_key_value(&attribute));
                        }
                        for event in span.events {
                            let mut sample_event = SampleSpanEvent {
                                resource: None,
                                instrumentation_scope: None,
                                name: event.name,
                                attributes: Vec::new(),
                                live_check_result: None,
                                timestamp: None,
                            };
                            for attribute in event.attributes {
                                sample_event
                                    .attributes
                                    .push(sample_attribute_from_key_value(&attribute));
                            }
                            sample_span.span_events.push(sample_event);
                        }
                        accumulator.add_sample(Sample::Span(sample_span));
                    }
                }
            }
            true
        }
        OtlpRequest::Profiles(profiles) => {
            let dictionary = profiles.dictionary;
            for resource_profile in profiles.resource_profiles {
                accumulate_resource(resource_profile.resource, accumulator);

                for scope_profile in resource_profile.scope_profiles {
                    for profile in &scope_profile.profiles {
                        let sample_profile = otlp_profile_to_sample(profile, dictionary.as_ref());
                        accumulator.add_sample(Sample::Profile(sample_profile));
                    }
                }
            }
            true
        }
        OtlpRequest::Stop(signal) => {
            info!("Received stop signal: {}", signal);
            false
        }
        OtlpRequest::Error(e) => {
            info!("Received error: {:?}", e);
            true // Continue processing
        }
    }
}

/// Infer a semantic convention registry from OTLP telemetry.
pub(crate) fn command(
    args: &RegistryInferArgs,
    cfg: Option<&WeaverConfig>,
    _vdir_loader: &VirtualDirectoryLoader,
) -> Result<ExitDirectives, DiagnosticMessages> {
    let cmd_config = load_config(args, cfg)?;
    let config = cmd_config.config;
    log::warn!(
        "The `registry infer` command is experimental and not yet stable. \
        The generated schema format, command options, and output may change in future versions."
    );

    let output = config.output;
    let grpc_address = config.otlp.grpc_address;
    let ports = ListenerPorts {
        grpc: config.otlp.grpc_port,
        http: config.otlp.http_port,
        admin: config.otlp.admin_port,
    };
    let inactivity_timeout = config.otlp.inactivity_timeout;

    info!("Weaver Registry Infer");
    info!("Starting OTLP gRPC server on {grpc_address}:{}", ports.grpc);

    // Start the OTLP gRPC server and get an iterator of requests
    let listener = listen_otlp_requests(
        &grpc_address,
        ports,
        Duration::from_secs(inactivity_timeout),
        config.otlp.max_message_size,
    )
    .map_err(DiagnosticMessages::from)?;

    info!(
        "OTLP gRPC server started on {} and OTLP HTTP server on {}. Waiting for telemetry...",
        listener.grpc_addr, listener.http_addr
    );
    info!(
        "To stop: press CTRL+C, send SIGHUP, or POST to http://{}/stop",
        listener.admin_addr
    );

    // Accumulate samples
    let mut accumulator = AccumulatedSamples::new();

    for request in listener.requests {
        if !process_otlp_request(request, &mut accumulator) {
            break;
        }
    }
    listener.handle.finish();

    let (resources, spans, metrics, events) = accumulator.stats();
    info!(
        "OTLP receiver stopped. Accumulated: {} resource attrs, {} spans, {} metrics, {} events",
        resources, spans, metrics, events
    );

    if accumulator.is_empty() {
        info!("No telemetry data received. No YAML file generated.");
    } else {
        // Create output directory
        fs::create_dir_all(&output).map_err(|e| {
            DiagnosticMessages::from(super::otlp::Error::OtlpError {
                error: format!("Failed to create output directory: {}", e),
            })
        })?;

        // Generate YAML
        let yaml = serde_saphyr::to_string(&Versioned::V2(accumulator.to_semconv_spec())).map_err(
            |e| {
                DiagnosticMessages::from(super::otlp::Error::OtlpError {
                    error: format!("Failed to serialize YAML: {}", e),
                })
            },
        )?;

        // Write to file
        let output_path = output.join("registry.yaml");
        fs::write(&output_path, yaml).map_err(|e| {
            DiagnosticMessages::from(super::otlp::Error::OtlpError {
                error: format!("Failed to write file: {}", e),
            })
        })?;

        info!("Generated registry file: {:?}", output_path);
    }

    log_success("Registry infer completed");

    Ok(ExitDirectives {
        exit_code: 0,
        warnings: None,
    })
}

#[cfg(test)]
mod tests {
    use super::RegistryInferArgs;

    #[test]
    fn test_config_cli_consistency() {
        use crate::registry::tests::assert_config_cli_consistency;
        assert_config_cli_consistency::<RegistryInferArgs>();
    }

    #[test]
    fn config_otlp_max_message_size_loads_from_weaver_toml() {
        use clap::Parser;
        use weaver_config::live_check::DEFAULT_MAX_OTLP_MESSAGE_BYTES;

        assert!(crate::Cli::try_parse_from([
            "weaver",
            "registry",
            "infer",
            "--otlp-max-message-size",
            "8MiB",
        ])
        .is_err());

        let cli =
            crate::Cli::try_parse_from(["weaver", "registry", "infer"]).expect("parse bare infer");
        let Some(crate::Commands::Registry(reg)) = cli.command else {
            panic!("expected registry command");
        };
        let crate::registry::RegistrySubCommand::Infer(args) = reg.command else {
            panic!("expected infer args");
        };

        let default_cmd = crate::registry::load_config(&args, None).expect("load default config");
        assert_eq!(
            default_cmd.config.otlp.max_message_size.as_bytes(),
            Some(DEFAULT_MAX_OTLP_MESSAGE_BYTES)
        );

        let temp_cfg = tempfile::NamedTempFile::new().expect("temp config file");
        std::fs::write(
            temp_cfg.path(),
            "[infer.otlp]\nmax_message_size = \"8MiB\"\n",
        )
        .expect("write custom config");
        let custom_wc = weaver_config::load(temp_cfg.path()).expect("load custom config");
        let custom_cmd =
            crate::registry::load_config(&args, Some(&custom_wc)).expect("load custom effective");
        assert_eq!(
            custom_cmd.config.otlp.max_message_size.as_bytes(),
            Some(8 * 1024 * 1024)
        );

        std::fs::write(
            temp_cfg.path(),
            "[infer.otlp]\nmax_message_size = \"unlimited\"\n",
        )
        .expect("write unlimited config");
        let unlimited_wc = weaver_config::load(temp_cfg.path()).expect("load unlimited config");
        let unlimited_cmd = crate::registry::load_config(&args, Some(&unlimited_wc))
            .expect("load unlimited effective");
        assert_eq!(unlimited_cmd.config.otlp.max_message_size.as_bytes(), None);
    }
}
