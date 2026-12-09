// SPDX-License-Identifier: Apache-2.0

//! Effective config types — concrete resolved settings for registry, policy, and diagnostics.
//!
//! Each type is built via three-layer merge: defaults → `.weaver.toml` → CLI overrides.

use std::collections::BTreeMap;
use std::path::PathBuf;

use weaver_common::vdir::{ByteSizeLimit, VirtualDirectoryPath};
use weaver_common::DurationLimit;
use weaver_semconv::schema_url::SchemaUrl;
use weaver_semconv::DEFAULT_MAX_YAML_FILE_BYTES;

use crate::registry::{
    DiagnosticsConfig, PolicyConfig, PolicyFindingFilter, RegistryConfig,
    DEFAULT_MAX_DEPENDENCY_WARNINGS,
};
use crate::resolve::ResolveConfig;

/// Default registry URL used when no registry is specified.
pub const DEFAULT_REGISTRY: &str =
    "https://github.com/open-telemetry/semantic-conventions.git[model]";

/// Default diagnostic format.
pub const DEFAULT_DIAGNOSTIC_FORMAT: &str = "ansi";

/// Default diagnostic template directory name.
pub const DEFAULT_DIAGNOSTIC_TEMPLATE: &str = "diagnostic_templates";

/// Effective registry settings — every field has a concrete value.
///
/// Built by layering: defaults → `.weaver.toml` → CLI overrides.
#[derive(Debug, Clone)]
pub struct EffectiveRegistryConfig {
    /// The registry path (local folder or Git URL).
    pub registry: VirtualDirectoryPath,
    /// Whether to follow symlinks when loading the registry.
    pub follow_symlinks: bool,
    /// Whether to include unreferenced signals from dependency registries.
    pub include_unreferenced: bool,
    /// Whether to use v2 schema.
    pub v2: bool,
    /// Maximum size in bytes accepted when reading a single semantic convention YAML file (`None` disables the limit).
    pub max_yaml_file_size: ByteSizeLimit,
    /// Maximum number of warnings propagated across dependency loading (`None` = unlimited).
    pub max_dependency_warnings: Option<usize>,
}

impl Default for EffectiveRegistryConfig {
    fn default() -> Self {
        Self {
            registry: DEFAULT_REGISTRY
                .parse()
                .expect("DEFAULT_REGISTRY is a valid VirtualDirectoryPath"),
            follow_symlinks: false,
            include_unreferenced: false,
            v2: false,
            max_yaml_file_size: ByteSizeLimit(Some(DEFAULT_MAX_YAML_FILE_BYTES)),
            max_dependency_warnings: Some(DEFAULT_MAX_DEPENDENCY_WARNINGS),
        }
    }
}

impl EffectiveRegistryConfig {
    /// Apply `.weaver.toml` registry section onto this effective config (layer 2).
    pub fn layer_config(&mut self, cfg: &RegistryConfig) {
        if let Some(path) = &cfg.path {
            if let Ok(parsed) = path.parse() {
                self.registry = parsed;
            }
        }
        if let Some(v) = cfg.follow_symlinks {
            self.follow_symlinks = v;
        }
        if let Some(v) = cfg.include_unreferenced {
            self.include_unreferenced = v;
        }
        if let Some(v) = cfg.v2 {
            self.v2 = v;
        }
        if let Some(limit) = cfg.max_yaml_file_size {
            self.max_yaml_file_size = limit;
        }
        if let Some(limit) = cfg.max_dependency_warnings {
            self.max_dependency_warnings = limit.as_count();
        }
    }
}

/// Effective policy settings — every field has a concrete value.
///
/// Built by layering: defaults → `.weaver.toml` → CLI overrides.
#[derive(Debug, Clone, Default)]
pub struct EffectivePolicyConfig {
    /// Policy file or directory paths.
    pub policies: Vec<VirtualDirectoryPath>,
    /// Whether to skip policy checks.
    pub skip_policies: bool,
    /// Whether to display the policy coverage report.
    pub display_policy_coverage: bool,
    /// Maximum wall-clock execution duration for Rego policy evaluation (`None` disables the limit).
    pub timeout: DurationLimit,
    /// Finding filters scoped by signal type, signal name, or context.
    pub finding_filters: Vec<PolicyFindingFilter>,
}

impl EffectivePolicyConfig {
    /// Returns an effective policy config that always skips policy checks.
    #[must_use]
    pub fn skip_all() -> Self {
        Self {
            skip_policies: true,
            ..Default::default()
        }
    }

    /// Apply `.weaver.toml` policy section onto this effective config (layer 2).
    pub fn layer_config(&mut self, cfg: &PolicyConfig) {
        if let Some(paths) = &cfg.paths {
            self.policies = paths.iter().filter_map(|p| p.parse().ok()).collect();
        }
        if let Some(v) = cfg.skip {
            self.skip_policies = v;
        }
        if let Some(filters) = &cfg.finding_filters {
            self.finding_filters = filters.clone();
        }
        if let Some(v) = cfg.display_policy_coverage {
            self.display_policy_coverage = v;
        }
        if let Some(timeout) = cfg.timeout {
            self.timeout = timeout;
        }
    }
}

/// Effective diagnostic settings — every field has a concrete value.
///
/// Built by layering: defaults → `.weaver.toml` → CLI overrides.
#[derive(Debug, Clone)]
pub struct EffectiveDiagnosticConfig {
    /// The diagnostic format (e.g. `ansi`, `json`, `gh_workflow_command`).
    pub diagnostic_format: String,
    /// Path to the diagnostic templates directory.
    pub diagnostic_template: PathBuf,
    /// Whether to send diagnostics to stdout instead of stderr.
    pub diagnostic_stdout: bool,
}

impl Default for EffectiveDiagnosticConfig {
    fn default() -> Self {
        Self {
            diagnostic_format: DEFAULT_DIAGNOSTIC_FORMAT.to_owned(),
            diagnostic_template: PathBuf::from(DEFAULT_DIAGNOSTIC_TEMPLATE),
            diagnostic_stdout: false,
        }
    }
}

impl EffectiveDiagnosticConfig {
    /// Apply `.weaver.toml` diagnostics section onto this effective config (layer 2).
    pub fn layer_config(&mut self, cfg: &DiagnosticsConfig) {
        if let Some(format) = &cfg.format {
            self.diagnostic_format.clone_from(format);
        }
        if let Some(template) = &cfg.template {
            self.diagnostic_template.clone_from(template);
        }
        if let Some(v) = cfg.stdout {
            self.diagnostic_stdout = v;
        }
    }
}

/// Effective resolution settings — every field has a concrete value.
///
/// Built by layering: defaults → `.weaver.toml` → CLI overrides.
#[derive(Debug, Clone, Default)]
pub struct EffectiveResolveConfig {
    /// Explicit overrides mapping a requested SchemaUrl to an alternative VirtualDirectoryPath.
    pub schema_url_overrides: BTreeMap<SchemaUrl, VirtualDirectoryPath>,
}

impl EffectiveResolveConfig {
    /// Apply `.weaver.toml` resolve section onto this effective config (layer 2).
    pub fn layer_config(&mut self, cfg: &ResolveConfig) {
        for (url_str, path_str) in &cfg.schema_url_overrides {
            let schema_url = match SchemaUrl::try_from(url_str.as_str()) {
                Ok(url) => url,
                Err(e) => {
                    log::warn!(
                        "Invalid schema URL '{url_str}' in [resolve.schema_url_overrides]: {e}"
                    );
                    continue;
                }
            };
            let path = match path_str.parse::<VirtualDirectoryPath>() {
                Ok(p) => p,
                Err(e) => {
                    log::warn!("Invalid path '{path_str}' in [resolve.schema_url_overrides] for '{url_str}': {e}");
                    continue;
                }
            };
            _ = self.schema_url_overrides.insert(schema_url, path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::registry::{DiagnosticsConfig, PolicyConfig, RegistryConfig};
    use crate::resolve::ResolveConfig;

    // ── EffectiveResolveConfig ────────────────────────────────────────────────

    #[test]
    fn test_resolve_default_values() {
        let cfg = EffectiveResolveConfig::default();
        assert!(cfg.schema_url_overrides.is_empty());
    }

    #[test]
    fn test_resolve_layer_config_applies_overrides() {
        let mut cfg = EffectiveResolveConfig::default();
        let mut overrides = BTreeMap::new();
        _ = overrides.insert(
            "https://opentelemetry.io/schemas/1.25.0".to_owned(),
            "data/registry-test-v2-dep/app_registry".to_owned(),
        );
        cfg.layer_config(&ResolveConfig {
            schema_url_overrides: overrides,
        });
        assert_eq!(cfg.schema_url_overrides.len(), 1);
        let url = SchemaUrl::try_from("https://opentelemetry.io/schemas/1.25.0").unwrap();
        assert!(cfg.schema_url_overrides.contains_key(&url));
    }

    #[test]
    fn test_resolve_layer_config_skips_invalid() {
        let mut cfg = EffectiveResolveConfig::default();
        let mut overrides = BTreeMap::new();
        _ = overrides.insert("invalid-url".to_owned(), "path/to/local".to_owned());
        cfg.layer_config(&ResolveConfig {
            schema_url_overrides: overrides,
        });
        assert!(cfg.schema_url_overrides.is_empty());
    }

    // ── EffectiveRegistryConfig ───────────────────────────────────────────────

    #[test]
    fn test_registry_default_values() {
        let cfg = EffectiveRegistryConfig::default();
        assert!(!cfg.follow_symlinks);
        assert!(!cfg.include_unreferenced);
        assert!(!cfg.v2);
        assert_eq!(
            cfg.max_dependency_warnings,
            Some(DEFAULT_MAX_DEPENDENCY_WARNINGS)
        );
        // Verify the default registry URL parses correctly (smoke-check).
        assert!(
            format!("{cfg:?}").contains("GitRepo"),
            "default registry should be a GitRepo"
        );
    }

    #[test]
    fn test_registry_layer_config_applies_all_fields() {
        let mut cfg = EffectiveRegistryConfig::default();
        cfg.layer_config(&RegistryConfig {
            path: Some("./local".to_owned()),
            follow_symlinks: Some(true),
            include_unreferenced: Some(true),
            v2: Some(true),
            max_dependency_warnings: Some("unlimited".parse().unwrap()),
            ..Default::default()
        });
        assert!(cfg.follow_symlinks);
        assert!(cfg.include_unreferenced);
        assert!(cfg.v2);
        assert_eq!(cfg.max_dependency_warnings, None);
    }

    #[test]
    fn test_registry_layer_config_skips_invalid_path() {
        let mut cfg = EffectiveRegistryConfig::default();
        let original_registry = cfg.registry.clone();
        // An empty string is not a valid VirtualDirectoryPath — should be ignored.
        cfg.layer_config(&RegistryConfig {
            path: Some(String::new()),
            ..Default::default()
        });
        assert_eq!(
            format!("{:?}", cfg.registry),
            format!("{:?}", original_registry),
            "invalid path should leave registry unchanged"
        );
    }

    #[test]
    fn test_registry_layer_config_partial() {
        let mut cfg = EffectiveRegistryConfig::default();
        assert_eq!(
            cfg.max_yaml_file_size.as_bytes(),
            Some(DEFAULT_MAX_YAML_FILE_BYTES)
        );
        cfg.layer_config(&RegistryConfig {
            follow_symlinks: Some(true),
            max_yaml_file_size: Some(ByteSizeLimit(Some(1024))),
            ..Default::default()
        });
        assert!(cfg.follow_symlinks);
        assert!(!cfg.include_unreferenced);
        assert!(!cfg.v2);
        assert_eq!(cfg.max_yaml_file_size.as_bytes(), Some(1024));

        cfg.layer_config(&RegistryConfig {
            max_yaml_file_size: Some(ByteSizeLimit(None)),
            ..Default::default()
        });
        assert_eq!(cfg.max_yaml_file_size.as_bytes(), None);
    }

    // ── EffectivePolicyConfig ─────────────────────────────────────────────────

    #[test]
    fn test_policy_default_values() {
        let cfg = EffectivePolicyConfig::default();
        assert!(!cfg.skip_policies);
        assert!(!cfg.display_policy_coverage);
        assert!(cfg.policies.is_empty());
    }

    #[test]
    fn test_policy_finding_filters_from_toml() {
        let config: crate::WeaverConfig = toml::from_str(
            r#"
            [[policy.finding_filters]]
            exclude = ["compatibility_entity_missing"]
            signal_type = "entity"
            signal_names = ["device*"]
            context = { attribute_key = "example.old" }
        "#,
        )
        .unwrap();
        let mut effective = EffectivePolicyConfig::default();
        effective.layer_config(&config.policy);
        assert_eq!(effective.finding_filters.len(), 1);
        assert_eq!(
            effective.finding_filters[0].exclude,
            ["compatibility_entity_missing"]
        );
        assert_eq!(effective.finding_filters[0].signal_names, ["device*"]);
        effective.layer_config(&PolicyConfig::default());
        assert_eq!(effective.finding_filters.len(), 1);
        let empty: crate::WeaverConfig = toml::from_str("[policy]\nfinding_filters = []").unwrap();
        effective.layer_config(&empty.policy);
        assert!(effective.finding_filters.is_empty());
        assert!(toml::from_str::<crate::WeaverConfig>(
            r#"
            [[policy.finding_filters]]
            exclude = ["removed"]
            unknown_field = "device"
        "#
        )
        .is_err());
    }

    #[test]
    fn test_policy_skip_all() {
        let cfg = EffectivePolicyConfig::skip_all();
        assert!(cfg.skip_policies);
        assert!(!cfg.display_policy_coverage);
        assert!(cfg.policies.is_empty());
    }

    #[test]
    fn test_policy_layer_config_applies_all_fields() {
        let mut cfg = EffectivePolicyConfig::default();
        cfg.layer_config(&PolicyConfig {
            paths: Some(vec!["./policies".to_owned()]),
            skip: Some(true),
            display_policy_coverage: Some(true),
            ..Default::default()
        });
        assert!(cfg.skip_policies);
        assert!(cfg.display_policy_coverage);
        assert_eq!(cfg.policies.len(), 1);
    }

    #[test]
    fn test_policy_layer_config_ignores_invalid_paths() {
        let mut cfg = EffectivePolicyConfig::default();
        // Empty strings are not valid VirtualDirectoryPath — filtered out.
        cfg.layer_config(&PolicyConfig {
            paths: Some(vec![String::new()]),
            ..Default::default()
        });
        assert!(cfg.policies.is_empty());
    }

    #[test]
    fn test_policy_layer_config_partial() {
        let mut cfg = EffectivePolicyConfig::default();
        assert_eq!(
            cfg.timeout.as_duration(),
            Some(weaver_checker::DEFAULT_EXECUTION_TIME_LIMIT)
        );
        cfg.layer_config(&PolicyConfig {
            skip: Some(true),
            timeout: Some(DurationLimit(Some(std::time::Duration::from_secs(120)))),
            ..Default::default()
        });
        assert!(cfg.skip_policies);
        assert!(!cfg.display_policy_coverage);
        assert_eq!(
            cfg.timeout.as_duration(),
            Some(std::time::Duration::from_secs(120))
        );

        cfg.layer_config(&PolicyConfig {
            timeout: Some(DurationLimit(None)),
            ..Default::default()
        });
        assert_eq!(cfg.timeout.as_duration(), None);
    }

    // ── EffectiveDiagnosticConfig ─────────────────────────────────────────────

    #[test]
    fn test_diagnostic_default_values() {
        let cfg = EffectiveDiagnosticConfig::default();
        assert_eq!(cfg.diagnostic_format, DEFAULT_DIAGNOSTIC_FORMAT);
        assert_eq!(
            cfg.diagnostic_template,
            PathBuf::from(DEFAULT_DIAGNOSTIC_TEMPLATE)
        );
        assert!(!cfg.diagnostic_stdout);
    }

    #[test]
    fn test_diagnostic_layer_config_applies_all_fields() {
        let mut cfg = EffectiveDiagnosticConfig::default();
        cfg.layer_config(&DiagnosticsConfig {
            format: Some("json".to_owned()),
            template: Some(PathBuf::from("my_templates")),
            stdout: Some(true),
        });
        assert_eq!(cfg.diagnostic_format, "json");
        assert_eq!(cfg.diagnostic_template, PathBuf::from("my_templates"));
        assert!(cfg.diagnostic_stdout);
    }

    #[test]
    fn test_diagnostic_layer_config_partial() {
        let mut cfg = EffectiveDiagnosticConfig::default();
        cfg.layer_config(&DiagnosticsConfig {
            format: Some("gh_workflow_command".to_owned()),
            ..Default::default()
        });
        assert_eq!(cfg.diagnostic_format, "gh_workflow_command");
        assert_eq!(
            cfg.diagnostic_template,
            PathBuf::from(DEFAULT_DIAGNOSTIC_TEMPLATE)
        );
        assert!(!cfg.diagnostic_stdout);
    }
}
