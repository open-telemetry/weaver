// SPDX-License-Identifier: Apache-2.0

//! Configuration structs for the `registry infer` subcommand.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::Deserialize;
use weaver_common::vdir::ByteSizeLimit;

use crate::live_check::DEFAULT_MAX_OTLP_MESSAGE_BYTES;

/// Infer a semantic convention registry by observing live OTLP telemetry.
#[derive(Debug, Clone, Deserialize, PartialEq, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[schemars(inline)]
pub struct InferConfig {
    /// Output folder for generated YAML files.
    pub output: PathBuf,
    /// OTLP listener settings.
    pub otlp: InferOtlpConfig,
}

impl Default for InferConfig {
    fn default() -> Self {
        Self {
            output: PathBuf::from("./inferred-registry/"),
            otlp: InferOtlpConfig::default(),
        }
    }
}

/// OTLP listener settings for infer.
#[derive(Debug, Clone, Deserialize, PartialEq, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct InferOtlpConfig {
    /// Address used by the gRPC and HTTP OTLP listeners and the admin port.
    pub grpc_address: String,
    /// Port used by the gRPC OTLP listener.
    pub grpc_port: u16,
    /// Port used by the HTTP OTLP listener (binary protobuf).
    pub http_port: u16,
    /// Port used by the HTTP admin server (endpoints: `/stop`, `/health`).
    pub admin_port: u16,
    /// Seconds of inactivity before auto-stop (0 = never).
    pub inactivity_timeout: u64,
    /// Maximum OTLP message size for gRPC (decoding/encoding) and HTTP (request body),
    /// defaulting to `4MiB`. Accepts integer bytes, byte-size strings (e.g. `"4MiB"`,
    /// `"16MiB"`), or `"unlimited"` / `"none"` / `0` to disable.
    ///
    /// Configured via `[infer.otlp].max_message_size` in `.weaver.toml`.
    /// Warning: disabling this limit allows any reachable client to send arbitrarily large
    /// messages into memory, especially when bound to non-loopback addresses (e.g. `0.0.0.0`).
    pub max_message_size: ByteSizeLimit,
}

impl Default for InferOtlpConfig {
    fn default() -> Self {
        Self {
            grpc_address: "127.0.0.1".to_owned(),
            grpc_port: 4317,
            http_port: 4318,
            admin_port: 8080,
            inactivity_timeout: 60,
            max_message_size: ByteSizeLimit(Some(DEFAULT_MAX_OTLP_MESSAGE_BYTES)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WeaverConfig;
    use std::path::Path;

    fn infer(config: &WeaverConfig) -> InferConfig {
        config
            .command_config("infer")
            .expect("the fixture section deserializes")
    }

    #[test]
    fn test_parse_empty_config() {
        let config: WeaverConfig = toml::from_str("").expect("Failed to parse empty TOML");
        assert_eq!(infer(&config), InferConfig::default());
    }

    #[test]
    fn test_parse_infer_settings() {
        let toml = r#"
[infer]
output = "out"

[infer.otlp]
grpc_address = "0.0.0.0"
grpc_port = 5317
admin_port = 5320
inactivity_timeout = 0
"#;
        let config: WeaverConfig = toml::from_str(toml).expect("Failed to parse TOML");
        let ic = infer(&config);
        assert_eq!(ic.output, Path::new("out"));
        assert_eq!(ic.otlp.grpc_address, "0.0.0.0");
        assert_eq!(ic.otlp.grpc_port, 5317);
        assert_eq!(ic.otlp.admin_port, 5320);
        assert_eq!(ic.otlp.inactivity_timeout, 0);
    }

    #[test]
    fn test_partial_otlp_keeps_defaults() {
        let toml = r#"
[infer.otlp]
grpc_port = 9999
"#;
        let config: WeaverConfig = toml::from_str(toml).expect("Failed to parse TOML");
        let ic = infer(&config);
        assert_eq!(ic.otlp.grpc_port, 9999);
        assert_eq!(ic.otlp.grpc_address, "127.0.0.1");
        assert_eq!(ic.otlp.admin_port, 8080);
    }

    #[test]
    fn test_flat_listener_key_is_rejected() {
        let toml = r#"
[infer]
grpc_port = 4317
"#;
        let config: WeaverConfig = toml::from_str(toml).expect("Failed to parse TOML");
        let result: Result<InferConfig, _> = config.command_config("infer");
        assert!(result.is_err());
    }

    #[test]
    fn test_otlp_max_message_size_default_custom_and_unlimited() {
        let default_cfg = InferOtlpConfig::default();
        assert_eq!(
            default_cfg.max_message_size.as_bytes(),
            Some(4 * 1024 * 1024)
        );

        let custom: WeaverConfig = toml::from_str(
            r#"
[infer.otlp]
max_message_size = "8MiB"
"#,
        )
        .expect("custom limit should parse");
        assert_eq!(
            infer(&custom).otlp.max_message_size.as_bytes(),
            Some(8 * 1024 * 1024)
        );

        for raw in ["\"unlimited\"", "\"none\"", "\"0\"", "0"] {
            let toml = format!(
                r#"
[infer.otlp]
max_message_size = {raw}
"#
            );
            let cfg: WeaverConfig = toml::from_str(&toml).expect("unlimited limit should parse");
            assert_eq!(
                infer(&cfg).otlp.max_message_size.as_bytes(),
                None,
                "expected None for {raw}"
            );
        }
    }
}
