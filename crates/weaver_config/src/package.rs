// SPDX-License-Identifier: Apache-2.0

//! Configuration structs for the `registry package` subcommand.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::Deserialize;

/// Package a resolved registry for publication (produces `resolved.yaml` and `manifest.yaml`).
#[derive(Debug, Clone, Deserialize, PartialEq, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[schemars(inline)]
pub struct PackageConfig {
    /// Path to the directory where the package will be written.
    pub output: PathBuf,
    /// URI where the resolved registry artifact will eventually be published.
    /// This value is embedded in the publication manifest as `resolved_registry_uri`.
    pub resolved_registry_uri: Option<String>,
    /// Annotation filtering rules applied before writing `resolved.yaml`.
    pub annotations: PackageAnnotationsConfig,
}

impl Default for PackageConfig {
    fn default() -> Self {
        Self {
            output: PathBuf::from("output"),
            resolved_registry_uri: None,
            annotations: PackageAnnotationsConfig::default(),
        }
    }
}

/// Annotation allowlist and denylist rules for `registry package`.
///
/// When `allow` is omitted, all annotations are stripped by default.
/// Setting `allow = ["*"]` keeps all annotations unless matched by `deny`.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PackageAnnotationsConfig {
    /// Dot-separated annotation paths to keep. `None` when omitted in config;
    /// `Some(vec![])` explicitly strips all annotations and cannot be widened by CLI flags.
    pub allow: Option<Vec<String>>,
    /// Dot-separated annotation paths to remove after applying allowlists.
    pub deny: Vec<String>,
    /// Additional sequential allowlist layers appended when CLI narrows a config-defined `allow`.
    #[serde(skip)]
    #[schemars(skip)]
    extra_allow_layers: Vec<Vec<String>>,
}

impl PackageAnnotationsConfig {
    /// Narrows this config with optional CLI allowlist and denylist flags.
    ///
    /// When `allow` is omitted in config, `cli_allow` sets the allowlist (a bare `cli_deny`
    /// leaves `allow` unset so default-strip remains active). When `allow` is already set in
    /// config, `cli_allow` is appended as an additional narrowing layer. `cli_deny` is always
    /// unioned with `deny`.
    pub fn narrow_with(&mut self, cli_allow: Option<&[String]>, cli_deny: Option<&[String]>) {
        if let Some(allow) = cli_allow {
            if self.allow.is_none() {
                self.allow = Some(allow.to_vec());
            } else {
                self.extra_allow_layers.push(allow.to_vec());
            }
        }
        if let Some(deny) = cli_deny {
            self.deny.extend(deny.iter().cloned());
        }
    }

    /// Returns sequential allowlist layers in evaluation order.
    ///
    /// Returns an empty slice when no allowlist was specified at either config or CLI layer.
    #[must_use]
    pub fn allow_layers(&self) -> Vec<&[String]> {
        let Some(first) = &self.allow else {
            return Vec::new();
        };
        let mut layers = Vec::with_capacity(1 + self.extra_allow_layers.len());
        layers.push(first.as_slice());
        layers.extend(self.extra_allow_layers.iter().map(Vec::as_slice));
        layers
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WeaverConfig;
    use std::path::Path;

    fn package(config: &WeaverConfig) -> PackageConfig {
        config
            .command_config("package")
            .expect("the fixture section deserializes")
    }

    #[test]
    fn test_parse_empty_config() {
        let config: WeaverConfig = toml::from_str("").expect("Failed to parse empty TOML");
        let pc = package(&config);
        assert_eq!(pc, PackageConfig::default());
        assert_eq!(pc.output, Path::new("output"));
        assert_eq!(pc.resolved_registry_uri, None);
        assert_eq!(pc.annotations.allow, None);
        assert!(pc.annotations.deny.is_empty());
        assert!(pc.annotations.allow_layers().is_empty());
    }

    #[test]
    fn test_parse_package_annotations() {
        let toml = r#"
[package]
output = "dist"
resolved_registry_uri = "https://example.com/semconv/1.0.0/resolved.yaml"

[package.annotations]
allow = ["value", "dependency_resolution.exclude"]
deny = ["*.policy_exceptions"]
"#;
        let config: WeaverConfig = toml::from_str(toml).expect("Failed to parse TOML");
        let pc = package(&config);
        assert_eq!(pc.output, Path::new("dist"));
        assert_eq!(
            pc.resolved_registry_uri.as_deref(),
            Some("https://example.com/semconv/1.0.0/resolved.yaml")
        );
        assert_eq!(
            pc.annotations.allow.as_deref(),
            Some(
                &[
                    "value".to_owned(),
                    "dependency_resolution.exclude".to_owned()
                ][..]
            )
        );
        assert_eq!(pc.annotations.deny, vec!["*.policy_exceptions".to_owned()]);
    }

    #[test]
    fn test_parse_explicit_empty_allow_distinct_from_omitted() {
        let toml = r#"
[package.annotations]
allow = []
"#;
        let config: WeaverConfig = toml::from_str(toml).expect("Failed to parse TOML");
        let pc = package(&config);
        assert_eq!(pc.annotations.allow, Some(Vec::new()));
        assert_eq!(pc.annotations.allow_layers(), vec![&[] as &[String]]);
    }

    #[test]
    fn test_unknown_fields_rejected() {
        let bad_pkg: WeaverConfig =
            toml::from_str("[package]\nannotation_filter = \".\"\n").expect("raw table parses");
        assert!(bad_pkg.command_config::<PackageConfig>("package").is_err());

        let bad_ann: WeaverConfig =
            toml::from_str("[package.annotations]\nunknown = []\n").expect("raw table parses");
        assert!(bad_ann.command_config::<PackageConfig>("package").is_err());
    }

    #[test]
    fn test_narrow_with_truth_table() {
        let s = |v: &str| v.to_owned();

        // (None, None) -> []
        let mut cfg = PackageAnnotationsConfig::default();
        cfg.narrow_with(None, None);
        assert!(cfg.allow_layers().is_empty());
        assert!(cfg.deny.is_empty());

        // (None, Some(cli_allow)) -> [cli_allow]
        let mut cfg = PackageAnnotationsConfig::default();
        let cli_allow = vec![s("value")];
        cfg.narrow_with(Some(&cli_allow), None);
        assert_eq!(cfg.allow_layers(), vec![cli_allow.as_slice()]);

        // (None, None) + cli_deny -> [] with deny populated (default-strip preserved)
        let mut cfg = PackageAnnotationsConfig::default();
        let cli_deny = vec![s("markdown")];
        cfg.narrow_with(None, Some(&cli_deny));
        assert!(cfg.allow_layers().is_empty());
        assert_eq!(cfg.deny, vec![s("markdown")]);

        // (Some(cfg_allow), None) -> [cfg_allow]
        let cfg_allow = vec![s("value"), s("code_generation")];
        let mut cfg = PackageAnnotationsConfig {
            allow: Some(cfg_allow.clone()),
            deny: vec![s("value.internal")],
            extra_allow_layers: Vec::new(),
        };
        cfg.narrow_with(None, None);
        assert_eq!(cfg.allow_layers(), vec![cfg_allow.as_slice()]);
        assert_eq!(cfg.deny, vec![s("value.internal")]);

        // (Some(cfg_allow), Some(cli_allow)) -> [cfg_allow, cli_allow], denies unioned
        let cli_allow = vec![s("value.unbounded_size")];
        let cli_deny = vec![s("*.policy_exceptions")];
        cfg.narrow_with(Some(&cli_allow), Some(&cli_deny));
        assert_eq!(
            cfg.allow_layers(),
            vec![cfg_allow.as_slice(), cli_allow.as_slice()]
        );
        assert_eq!(
            cfg.deny,
            vec![s("value.internal"), s("*.policy_exceptions")]
        );

        // (Some([]), Some(["*"])) -> [[], ["*"]] (cannot widen explicit empty allow)
        let mut cfg = PackageAnnotationsConfig {
            allow: Some(Vec::new()),
            deny: Vec::new(),
            extra_allow_layers: Vec::new(),
        };
        let wildcard = vec![s("*")];
        cfg.narrow_with(Some(&wildcard), None);
        assert_eq!(cfg.allow_layers(), vec![&[][..], wildcard.as_slice()]);
    }
}
