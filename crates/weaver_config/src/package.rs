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
/// Built-in unfilterable keys (such as `dependency_resolution`) are always preserved in full
/// and cannot be listed in `deny`. All other annotations are stripped unless matched by `allow`
/// and not matched by `deny`.
///
/// Paths are dot-separated segments (max depth 128). Unquoted segments allow ASCII letters,
/// digits, `_`, and `-`; keys with other characters must be JSON-quoted (e.g.
/// `"com.example".flag`). A wildcard `*` is only allowed as a trailing non-root segment
/// (e.g. `code_generation.*`). Exact `key` keeps empty objects (`{}`), whereas `key.*` drops
/// empty objects.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PackageAnnotationsConfig {
    /// Dot-separated annotation paths to keep. Empty by default (only built-in unfilterable
    /// keys are preserved).
    pub allow: Vec<String>,
    /// Dot-separated annotation paths to remove after applying `allow`.
    pub deny: Vec<String>,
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
        assert!(pc.annotations.allow.is_empty());
        assert!(pc.annotations.deny.is_empty());
    }

    #[test]
    fn test_parse_package_annotations() {
        let toml = r#"
[package]
output = "dist"
resolved_registry_uri = "https://example.com/semconv/1.0.0/resolved.yaml"

[package.annotations]
allow = ["value", "code_generation.*"]
deny = ["code_generation.internal.*"]
"#;
        let config: WeaverConfig = toml::from_str(toml).expect("Failed to parse TOML");
        let pc = package(&config);
        assert_eq!(pc.output, Path::new("dist"));
        assert_eq!(
            pc.resolved_registry_uri.as_deref(),
            Some("https://example.com/semconv/1.0.0/resolved.yaml")
        );
        assert_eq!(
            pc.annotations.allow,
            vec!["value".to_owned(), "code_generation.*".to_owned()]
        );
        assert_eq!(
            pc.annotations.deny,
            vec!["code_generation.internal.*".to_owned()]
        );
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
}
