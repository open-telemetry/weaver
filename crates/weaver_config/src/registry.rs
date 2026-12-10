// SPDX-License-Identifier: Apache-2.0

//! Shared configuration for registry, policy, and diagnostic settings.
//!
//! These sections apply to all subcommands that accept them (check, generate,
//! live-check, etc.). CLI flags always take precedence over config values.

use std::collections::BTreeMap;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use weaver_checker::{Error as CheckerError, FindingMatcher};
use weaver_common::vdir::{ArchiveFileLimit, ByteSizeLimit};
use weaver_common::{CountLimit, DurationLimit};

/// Default maximum number of warnings propagated from dependency loading.
pub const DEFAULT_MAX_DEPENDENCY_WARNINGS: usize = 10_000;

/// Virtual directory download and archive extraction limits (`[vdir]` in `.weaver.toml`).
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[schemars(inline)]
pub struct VdirConfig {
    /// Maximum size in bytes for HTTP downloads and total uncompressed archive extraction.
    /// Accepts non-negative integers, byte-size strings (e.g. `"512MiB"`, `"1GiB"`), or
    /// `"unlimited"` / `0` to disable.
    pub max_size: Option<ByteSizeLimit>,
    /// Maximum number of entries allowed when extracting `.tar.gz` or `.zip` archives.
    /// Accepts non-negative integers or `"unlimited"` / `0` to disable.
    pub max_archive_files: Option<ArchiveFileLimit>,
}

/// Registry configuration — where to load the semantic convention registry from.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, JsonSchema)]
#[serde(default)]
#[schemars(inline)]
pub struct RegistryConfig {
    /// Local folder, Git repo URL, or Git archive URL.
    pub path: Option<String>,
    /// Follow symlinks when loading the registry.
    pub follow_symlinks: Option<bool>,
    /// Include signals and attributes from dependency registries even if
    /// not explicitly referenced.
    pub include_unreferenced: Option<bool>,
    /// Use version 2 of the schema.
    pub v2: Option<bool>,
    /// Maximum size in bytes accepted when reading a single semantic convention YAML file.
    /// Accepts non-negative integers, byte-size strings (e.g. `"64MiB"`, `"128MiB"`),
    /// or `"unlimited"` / `0` to disable.
    pub max_yaml_file_size: Option<ByteSizeLimit>,
    /// Maximum number of warnings propagated across dependency loading.
    /// Accepts a positive integer or `"unlimited"` / `"none"` / `0` to disable.
    /// Defaults to `10000`.
    pub max_dependency_warnings: Option<CountLimit>,
}

/// Policy configuration — which policy files to check against.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, JsonSchema)]
#[serde(default)]
#[schemars(inline)]
pub struct PolicyConfig {
    /// Policy file or directory paths. Directories load all `.rego` files.
    pub paths: Option<Vec<String>>,
    /// Skip policy checks entirely.
    pub skip: Option<bool>,
    /// Display the policy coverage report.
    pub display_policy_coverage: Option<bool>,
    /// Maximum wall-clock execution duration for Rego policy evaluation.
    /// Accepts duration strings (e.g. `"30s"`, `"500ms"`, `"2m"`), integer seconds,
    /// or `"unlimited"` / `0` to disable.
    pub timeout: Option<DurationLimit>,
    /// Finding filters scoped by signal type, signal name, or context.
    pub finding_filters: Option<Vec<PolicyFindingFilter>>,
}

/// Excludes finding IDs within an optional signal and context scope.
#[derive(Debug, Clone, Deserialize, PartialEq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicyFindingFilter {
    /// Finding IDs to exclude.
    pub exclude: Vec<String>,
    /// Optional exact signal type.
    pub signal_type: Option<String>,
    /// Optional signal name glob patterns.
    #[serde(default)]
    pub signal_names: Vec<String>,
    /// Context keys that must match; additional finding keys are allowed.
    #[serde(default)]
    pub context: BTreeMap<String, Value>,
}

impl TryFrom<&PolicyFindingFilter> for FindingMatcher {
    type Error = CheckerError;

    fn try_from(filter: &PolicyFindingFilter) -> Result<Self, Self::Error> {
        Self::new(
            &filter.exclude,
            filter.signal_type.as_deref(),
            &filter.signal_names,
            &filter.context,
        )
    }
}

/// Diagnostic output configuration.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, JsonSchema)]
#[serde(default)]
#[schemars(inline)]
pub struct DiagnosticsConfig {
    /// Format for diagnostic messages: `ansi`, `json`, `gh_workflow_command`.
    pub format: Option<String>,
    /// Path to the directory where the diagnostic templates are located.
    pub template: Option<PathBuf>,
    /// Send diagnostic output to stdout instead of stderr.
    pub stdout: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::{CheckerError, FindingMatcher, PolicyFindingFilter};
    use crate::WeaverConfig;

    #[test]
    fn policy_filters_reject_live_check_only_fields() {
        for (key, value) in [
            ("sample_names", serde_json::json!(["device"])),
            ("exclude_samples", serde_json::json!(["device"])),
            ("min_level", serde_json::json!("violation")),
        ] {
            let mut config = serde_json::json!({"exclude": ["removed"]});
            config[key] = value;
            assert!(serde_json::from_value::<PolicyFindingFilter>(config).is_err());
        }
    }

    #[test]
    fn policy_filter_conversion_rejects_invalid_patterns() {
        let filter: PolicyFindingFilter = toml::from_str(
            r#"
            exclude = ["removed"]
            signal_names = ["["]
            "#,
        )
        .unwrap();
        assert!(matches!(
            FindingMatcher::try_from(&filter),
            Err(CheckerError::InvalidGlobPattern { .. })
        ));
    }

    #[test]
    fn test_parse_shared_sections() {
        let toml = r#"
[registry]
path = "https://github.com/open-telemetry/semantic-conventions.git"
follow_symlinks = true
include_unreferenced = true
v2 = true

[policy]
paths = ["./policies", "./extra_policies"]
skip = true

[diagnostics]
format = "json"
template = "my_templates"
stdout = true
"#;
        let config: WeaverConfig = toml::from_str(toml).expect("Failed to parse TOML");

        let reg = &config.registry;
        assert_eq!(
            reg.path.as_deref(),
            Some("https://github.com/open-telemetry/semantic-conventions.git")
        );
        assert_eq!(reg.follow_symlinks, Some(true));
        assert_eq!(reg.include_unreferenced, Some(true));
        assert_eq!(reg.v2, Some(true));
        assert!(reg.max_dependency_warnings.is_none());

        let pol = &config.policy;
        assert_eq!(
            pol.paths.as_deref(),
            Some(&["./policies".to_owned(), "./extra_policies".to_owned()][..])
        );
        assert_eq!(pol.skip, Some(true));

        let diag = &config.diagnostics;
        assert_eq!(diag.format.as_deref(), Some("json"));
        assert_eq!(
            diag.template.as_deref(),
            Some(std::path::Path::new("my_templates"))
        );
        assert_eq!(diag.stdout, Some(true));
    }

    #[test]
    fn test_parse_partial_shared_sections() {
        let toml = r#"
[registry]
v2 = true
"#;
        let config: WeaverConfig = toml::from_str(toml).expect("Failed to parse TOML");
        assert_eq!(config.registry.v2, Some(true));
        assert!(config.registry.path.is_none());
        assert!(config.registry.follow_symlinks.is_none());
        assert!(config.policy.paths.is_none());
        assert!(config.diagnostics.format.is_none());
    }

    #[test]
    fn test_empty_config_has_default_shared_sections() {
        let config: WeaverConfig = toml::from_str("").expect("Failed to parse empty TOML");
        assert!(config.registry.path.is_none());
        assert!(config.policy.paths.is_none());
        assert!(config.diagnostics.format.is_none());
        assert!(config.vdir.max_size.is_none());
        assert!(config.vdir.max_archive_files.is_none());
    }

    #[test]
    fn test_parse_vdir_limits_config() {
        let toml = r#"
[vdir]
max_size = "1GiB"
max_archive_files = 100000
"#;
        let config: WeaverConfig = toml::from_str(toml).expect("Failed to parse TOML");
        assert_eq!(
            config.vdir.max_size.and_then(|l| l.as_bytes()),
            Some(1024 * 1024 * 1024)
        );
        assert_eq!(
            config.vdir.max_archive_files.and_then(|l| l.as_count()),
            Some(100_000)
        );

        let unlimited_toml = r#"
[vdir]
max_size = "unlimited"
max_archive_files = 0
"#;
        let unlimited_cfg: WeaverConfig =
            toml::from_str(unlimited_toml).expect("Failed to parse unlimited TOML");
        assert_eq!(
            unlimited_cfg.vdir.max_size.map(|l| l.as_bytes()),
            Some(None)
        );
        assert_eq!(
            unlimited_cfg.vdir.max_archive_files.map(|l| l.as_count()),
            Some(None)
        );

        let int_toml = r#"
[vdir]
max_size = 2048
max_archive_files = "unlimited"
"#;
        let int_cfg: WeaverConfig = toml::from_str(int_toml).expect("Failed to parse int TOML");
        assert_eq!(int_cfg.vdir.max_size.and_then(|l| l.as_bytes()), Some(2048));
        assert_eq!(
            int_cfg.vdir.max_archive_files.map(|l| l.as_count()),
            Some(None)
        );
    }

    #[test]
    fn test_parse_registry_max_yaml_file_size_config() {
        let sized: WeaverConfig = toml::from_str(
            r#"
[registry]
max_yaml_file_size = "128MiB"
"#,
        )
        .expect("valid max_yaml_file_size");
        assert_eq!(
            sized.registry.max_yaml_file_size.and_then(|l| l.as_bytes()),
            Some(128 * 1024 * 1024)
        );

        for raw in ["\"unlimited\"", "\"none\"", "0"] {
            let cfg: WeaverConfig =
                toml::from_str(&format!("[registry]\nmax_yaml_file_size = {raw}\n"))
                    .expect("valid unlimited max_yaml_file_size");
            assert_eq!(
                cfg.registry.max_yaml_file_size.map(|l| l.as_bytes()),
                Some(None)
            );
        }
    }

    #[test]
    fn test_parse_registry_max_dependency_warnings() {
        let int_cfg: WeaverConfig = toml::from_str("[registry]\nmax_dependency_warnings = 25000\n")
            .expect("Failed to parse integer max_dependency_warnings");
        assert_eq!(
            int_cfg
                .registry
                .max_dependency_warnings
                .and_then(|l| l.as_count()),
            Some(25_000)
        );

        for raw in ["\"unlimited\"", "\"none\"", "0"] {
            let unlimited_cfg: WeaverConfig =
                toml::from_str(&format!("[registry]\nmax_dependency_warnings = {raw}\n"))
                    .expect("Failed to parse unlimited max_dependency_warnings");
            assert_eq!(
                unlimited_cfg
                    .registry
                    .max_dependency_warnings
                    .map(|l| l.as_count()),
                Some(None)
            );
        }
    }

    #[test]
    fn test_parse_policy_timeout_config() {
        let dur_toml = r#"
[policy]
timeout = "500ms"
"#;
        let dur_cfg: WeaverConfig = toml::from_str(dur_toml).expect("valid policy duration");
        assert_eq!(
            dur_cfg.policy.timeout.and_then(|l| l.as_duration()),
            Some(std::time::Duration::from_millis(500))
        );

        let secs_toml = r#"
[policy]
timeout = 45
"#;
        let secs_cfg: WeaverConfig =
            toml::from_str(secs_toml).expect("valid policy integer seconds");
        assert_eq!(
            secs_cfg.policy.timeout.and_then(|l| l.as_duration()),
            Some(std::time::Duration::from_secs(45))
        );

        for raw in ["\"unlimited\"", "\"none\"", "0", "\"0\""] {
            let toml = format!("[policy]\ntimeout = {raw}\n");
            let cfg: WeaverConfig = toml::from_str(&toml).expect("valid unlimited policy timeout");
            assert_eq!(cfg.policy.timeout.map(|l| l.as_duration()), Some(None));
        }
    }
}
